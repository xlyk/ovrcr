//! `ovrcr operator` — the dedicated Pi profile, its model list, and the hidden worker.
use super::{
    AppResult, RuntimeError,
    args::{OperatorAuthCommand, OperatorCommand},
    output::print_json,
};
use ovrcr::operator::pi;
use ovrcr::protocol::{
    ErrorCode, FIRST_CLASS_OPERATOR_PROVIDERS, OperatorConversationId, OperatorRunIdentity,
    SessionId, SessionRunId, canonical_operator_provider, operator_provider_env_var,
    operator_provider_label, validate_operator_provider_key,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{self, BufRead, IsTerminal, Write};
use std::os::fd::AsRawFd;

pub(super) fn run(command: OperatorCommand, json_output: bool) -> AppResult<()> {
    match command {
        OperatorCommand::Worker {
            conversation,
            session,
            run,
        } => ovrcr::operator::worker::run(OperatorRunIdentity {
            conversation: OperatorConversationId(conversation),
            session: SessionId(session),
            run: SessionRunId(run),
        })
        .map_err(RuntimeError::internal),
        OperatorCommand::Setup => setup(json_output),
        OperatorCommand::Auth { command } => auth(command, json_output),
        OperatorCommand::Models => models(json_output),
    }
}

/// Native pi owns sign-in, model choice and sign-out; OVRCR only prepares the profile.
fn setup(json_output: bool) -> AppResult<()> {
    if json_output {
        return Err(RuntimeError::new(
            ErrorCode::InvalidRequest,
            "ovrcr operator setup is interactive; drop --json to run it",
        ));
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(RuntimeError::new(
            ErrorCode::InvalidRequest,
            "ovrcr operator setup needs an interactive terminal",
        ));
    }
    eprintln!(
        "OVRCR Operator uses a dedicated Pi profile, separate from your own Pi account.\n\
         \n\
         In the Pi session that starts next:\n\
         \n  /login    sign in to a subscription or API-key provider (Claude, Gemini, OpenAI, DeepSeek)\n  \
         /model    choose this profile's default model\n  \
         /logout   remove the account from this profile\n\
         \n\
         For non-interactive API-key setup, you can also run:\n  \
         ovrcr operator auth set <provider> [--from-env [VAR] | --command CMD]\n\
         \n\
         Then leave the session. Operator keeps using this conversation's model\n\
         unless a model is chosen in OVRCR settings."
    );
    pi::run_setup().map_err(|error| match error.kind() {
        pi::PiErrorKind::Unavailable => {
            RuntimeError::new(ErrorCode::Internal, error.user_message())
        }
        // Setup is the one place a native launch failure is not a turn failure.
        _ => RuntimeError::new(
            ErrorCode::Internal,
            "Could not start native Pi setup; install pi and run it again.",
        ),
    })
}

fn auth(command: OperatorAuthCommand, json_output: bool) -> AppResult<()> {
    let paths = pi::resolve_paths().map_err(auth_error)?;
    match command {
        OperatorAuthCommand::Set {
            provider,
            from_env,
            command,
            force,
        } => auth_set(&paths, &provider, from_env, command, force, json_output),
        OperatorAuthCommand::Status => auth_status(&paths, json_output),
        OperatorAuthCommand::Remove { provider } => auth_remove(&paths, &provider, json_output),
    }
}

fn auth_error(error: pi::PiError) -> RuntimeError {
    let code = match error.kind() {
        pi::PiErrorKind::Request => ErrorCode::InvalidRequest,
        _ => ErrorCode::Internal,
    };
    RuntimeError::new(code, error.detail())
}

fn auth_set(
    paths: &pi::PiPaths,
    provider: &str,
    from_env: Option<String>,
    command: Option<String>,
    force: bool,
    json_output: bool,
) -> AppResult<()> {
    let canonical = canonical_operator_provider(provider);
    if validate_operator_provider_key(&canonical).is_err() {
        return Err(RuntimeError::new(
            ErrorCode::InvalidRequest,
            "Operator provider name is invalid.",
        ));
    }
    let secret_or_command = if let Some(cmd) = command {
        let trimmed = cmd.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(RuntimeError::new(
                ErrorCode::InvalidRequest,
                "Secret-manager command must be non-empty and single-line.",
            ));
        }
        let body = trimmed.strip_prefix('!').unwrap_or(trimmed).trim();
        if body.is_empty() {
            return Err(RuntimeError::new(
                ErrorCode::InvalidRequest,
                "Secret-manager command cannot be empty.",
            ));
        }
        format!("!{body}")
    } else if let Some(var_name) = from_env {
        let env_key = if var_name.trim().is_empty() {
            operator_provider_env_var(&canonical)
                .ok_or_else(|| {
                    RuntimeError::new(
                        ErrorCode::InvalidRequest,
                        format!(
                            "No default environment variable is known for \"{canonical}\"; pass --from-env VAR."
                        ),
                    )
                })?
                .to_owned()
        } else {
            var_name.trim().to_owned()
        };
        let value = std::env::var(&env_key).map_err(|_| {
            RuntimeError::new(
                ErrorCode::InvalidRequest,
                format!("Environment variable {env_key} is not set or not valid UTF-8."),
            )
        })?;
        if value.trim().is_empty() {
            return Err(RuntimeError::new(
                ErrorCode::InvalidRequest,
                format!("Environment variable {env_key} is empty."),
            ));
        }
        value
    } else if io::stdin().is_terminal() {
        read_secret_tty(&canonical)?
    } else {
        read_secret_stdin()?
    };

    let (stored_provider, kind) =
        pi::set_api_key_auth(paths, &canonical, &secret_or_command, force).map_err(auth_error)?;
    let pi_status = pi::check_provider_auth(paths, &stored_provider);
    if json_output {
        print_json(&json!({
            "provider": stored_provider,
            "kind": kind.as_str(),
            "pi_status": pi_status.as_str(),
        }))?;
    } else {
        println!(
            "Saved {} credential for {} (pi status: {}).",
            kind.as_str(),
            stored_provider,
            pi_status.as_str()
        );
    }
    Ok(())
}

fn auth_status(paths: &pi::PiPaths, json_output: bool) -> AppResult<()> {
    let entries = pi::list_auth_entries(paths).map_err(auth_error)?;
    let by_provider: BTreeMap<String, pi::AuthCredentialKind> = entries
        .into_iter()
        .map(|entry| (entry.provider, entry.kind))
        .collect();
    if json_output {
        let providers: Vec<_> = FIRST_CLASS_OPERATOR_PROVIDERS
            .iter()
            .map(|(id, label)| {
                let kind = by_provider.get(*id);
                json!({
                    "provider": id,
                    "label": label,
                    "configured": kind.is_some(),
                    "kind": kind.map(pi::AuthCredentialKind::as_str),
                })
            })
            .chain(
                by_provider
                    .iter()
                    .filter(|(id, _)| operator_provider_label(id.as_str()).is_none())
                    .map(|(id, kind)| {
                        json!({
                            "provider": id,
                            "label": id,
                            "configured": true,
                            "kind": kind.as_str(),
                        })
                    }),
            )
            .collect();
        print_json(&json!({ "providers": providers }))?;
    } else {
        for (id, label) in FIRST_CLASS_OPERATOR_PROVIDERS {
            match by_provider.get(*id) {
                Some(kind) => println!("{id:<12} {label:<12} configured ({})", kind.as_str()),
                None => println!("{id:<12} {label:<12} not configured"),
            }
        }
        for (id, kind) in &by_provider {
            if operator_provider_label(id).is_none() {
                println!("{id:<12} {id:<12} configured ({})", kind.as_str());
            }
        }
    }
    Ok(())
}

fn auth_remove(paths: &pi::PiPaths, provider: &str, json_output: bool) -> AppResult<()> {
    let (canonical, removed) = pi::remove_auth(paths, provider).map_err(auth_error)?;
    if json_output {
        print_json(&json!({
            "provider": canonical,
            "removed": removed,
        }))?;
    } else if removed {
        println!("Removed stored credential for {canonical}.");
    } else {
        println!("No stored credential for {canonical}.");
    }
    Ok(())
}

struct EchoGuard {
    fd: i32,
    original: libc::termios,
}

impl EchoGuard {
    fn disable_echo(fd: i32) -> io::Result<Self> {
        let mut termios: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let original = termios;
        termios.c_lflag &= !libc::ECHO;
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &termios) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, original })
    }
}

impl Drop for EchoGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.original);
        }
    }
}

fn read_secret_tty(provider: &str) -> AppResult<String> {
    let stdin = io::stdin();
    let fd = stdin.as_raw_fd();
    let mut stderr = io::stderr();
    write!(stderr, "Enter API key for {provider}: ").map_err(RuntimeError::internal)?;
    stderr.flush().map_err(RuntimeError::internal)?;
    let _guard = EchoGuard::disable_echo(fd).map_err(RuntimeError::internal)?;
    let mut line = String::new();
    let read = stdin.lock().read_line(&mut line);
    drop(_guard);
    let _ = writeln!(stderr);
    read.map_err(RuntimeError::internal)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(RuntimeError::new(
            ErrorCode::InvalidRequest,
            "API key cannot be empty.",
        ));
    }
    Ok(trimmed.to_owned())
}

fn read_secret_stdin() -> AppResult<String> {
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(RuntimeError::internal)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(RuntimeError::new(
            ErrorCode::InvalidRequest,
            "API key read from stdin cannot be empty.",
        ));
    }
    Ok(trimmed.to_owned())
}

fn models(json_output: bool) -> AppResult<()> {
    let models = pi::list_models()
        .map_err(|error| RuntimeError::new(ErrorCode::Internal, error.user_message()))?;
    if json_output {
        let entries: Vec<_> = models
            .iter()
            .map(|model| {
                json!({
                    "provider": model.provider,
                    "id": model.id,
                    "name": model.name,
                })
            })
            .collect();
        print_json(&json!({ "models": entries }))?;
    } else if !models.is_empty() {
        for model in &models {
            println!("{}/{}\t{}", model.provider, model.id, model.name);
        }
    }
    if models.is_empty() {
        // An empty native list is empty; never invent default identifiers.
        eprintln!("No Pi model selected; run ovrcr operator setup.");
    }
    Ok(())
}
