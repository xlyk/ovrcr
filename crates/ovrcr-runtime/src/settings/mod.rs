//! The one settings loader (ADR 0007).
//!
//! Reads the settings document and returns every effective value, its source,
//! and the findings. A bad value defaults only its own setting; a wrong-typed
//! element of a list or table drops only that element; an unknown key or
//! spelling is a finding; only an unparseable document falls back to all
//! defaults. An explicitly invalid sound choice instead suppresses sound.
//! Nothing here fails: a settings mistake never stops the Server.

use ovrcr_protocol::{
    AgentModelPolicy, AgentOverride, AutomaticLocalTerminals, DelegationHarness,
    DelegationSettings, LaunchChoice, NativeCommand, ReadySoundChoice, SettingRow, Settings,
    SettingsFinding, SettingsReport, SidebarView, ThemeId,
};
#[cfg(test)]
use ovrcr_protocol::{SettingOwner, SettingSource};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

mod write;
pub use write::set;

/// Environment variable that chooses the settings document path. It selects
/// a file only; there is no per-setting environment layer.
pub const DOCUMENT_ENV: &str = "OVRCR_DASHBOARD_CONFIG";

pub use ovrcr_protocol::{DESKTOP_NOTIFICATIONS_OFF, ITERM_FOCUS_OFF, QUOTA_OFF, TITLES_OFF};

/// `OVRCR_DASHBOARD_CONFIG`, else `dashboard.toml` in the instance directory.
pub fn document_path(home: &Path) -> PathBuf {
    document_path_with(home, std::env::var_os(DOCUMENT_ENV))
}

fn document_path_with(home: &Path, env: Option<std::ffi::OsString>) -> PathBuf {
    env.map(PathBuf::from)
        .unwrap_or_else(|| crate::config::settings_document_path(home))
}

/// Load the settings document for the instance whose identity is `home`.
pub fn load(home: &Path) -> SettingsReport {
    load_document(home, &document_path(home))
}

/// Load `document`, and report a `[quota]` table left in the preserved identity file.
pub fn load_document(home: &Path, document: &Path) -> SettingsReport {
    let mut report = match std::fs::read_to_string(document) {
        Ok(text) => parse(document, &text),
        Err(error) => {
            let mut report = parse(document, "");
            // A missing file is a fresh install. Reading a symlink whose
            // target does not exist is NotFound too, but that path is a
            // document the user pointed at, so it is a finding rather than silence.
            if error.kind() == std::io::ErrorKind::NotFound && is_symlink(document) {
                report.findings.push(SettingsFinding {
                    key: None,
                    message: format!(
                        "settings document {} is a dangling symlink",
                        document.display()
                    ),
                    line: None,
                });
            } else if error.kind() != std::io::ErrorKind::NotFound {
                report.findings.push(SettingsFinding {
                    key: None,
                    message: format!("cannot read settings document: {error}"),
                    line: None,
                });
            }
            report
        }
    };
    let identity_path = crate::config::legacy_identity_path(home);
    if let Ok(text) = std::fs::read_to_string(&identity_path)
        && let Ok(identity) = toml_edit::Document::parse(text.as_str())
        && let Some((key, item)) = identity.as_table().get_key_value("quota")
    {
        report.findings.push(SettingsFinding {
            key: Some("quota".into()),
            message: format!(
                "quota settings belong in dashboard.toml; the [quota] table in {} configures nothing",
                identity_path.display()
            ),
            line: key.span().or_else(|| item.span()).map(|s| line_at(&text, s.start)),
        });
    }
    if std::env::var_os(crate::config::HOME_ENV).is_none()
        && let Some(alias) = std::env::var_os(crate::config::CONFIG_ENV)
    {
        let alias = PathBuf::from(alias);
        report.findings.push(SettingsFinding {
            key: None,
            message: crate::config::config_alias_finding(&alias),
            line: None,
        });
    }
    report
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// Parse document text. `path` is recorded in the report only.
pub fn parse(path: &Path, text: &str) -> SettingsReport {
    let mut loader = Loader {
        text,
        spans: None,
        findings: Vec::new(),
        set: HashSet::new(),
    };
    let mut settings = defaults();
    let parsed = toml::from_str::<toml::Table>(text);
    let unparseable = parsed.is_err();
    match parsed {
        Ok(mut table) => {
            loader.spans = toml_edit::Document::parse(text).ok();
            loader.read(&mut table, &mut settings);
        }
        Err(error) => loader.findings.push(SettingsFinding {
            key: None,
            message: format!(
                "settings document is not valid TOML, so every setting uses its default: {}",
                error.message()
            ),
            line: error.span().map(|span| line_at(text, span.start)),
        }),
    }
    let rows = rows(&settings, &loader.set);
    SettingsReport {
        path: path.to_path_buf(),
        read_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
        settings,
        rows,
        findings: loader.findings,
        unparseable,
    }
}

pub fn defaults() -> Settings {
    Settings {
        picker_roots: ["~/Code", "~/src", "~"]
            .into_iter()
            .map(expand_tilde)
            .filter(|path| path.exists())
            .collect(),
        ..Settings::default()
    }
}

struct Loader<'a> {
    text: &'a str,
    spans: Option<toml_edit::Document<&'a str>>,
    findings: Vec<SettingsFinding>,
    /// Dotted keys whose effective value came from the document.
    set: HashSet<String>,
}

impl Loader<'_> {
    fn read(&mut self, table: &mut toml::Table, settings: &mut Settings) {
        self.value(
            table,
            "desktop_notifications",
            &mut settings.desktop_notifications,
        );
        self.value(table, "ready_sound", &mut settings.ready_sound);
        if table.contains_key(ReadySoundChoice::KEY) {
            self.accept(
                ReadySoundChoice::KEY,
                &mut settings.ready_sound_choice,
                None,
            );
            if let Some(raw) = self.take::<String>(table, ReadySoundChoice::KEY) {
                match ReadySoundChoice::parse(&raw) {
                    Some(choice) => self.accept(
                        ReadySoundChoice::KEY,
                        &mut settings.ready_sound_choice,
                        Some(choice),
                    ),
                    None => self.finding(
                        ReadySoundChoice::KEY,
                        format!("unknown value {raw:?}; expected \"default\", \"tap\", \"chime\" or \"rise\""),
                    ),
                }
            }
        }
        if let Some(raw) = self.take::<String>(table, ThemeId::KEY) {
            match ThemeId::parse(&raw) {
                Some(theme) => self.accept(ThemeId::KEY, &mut settings.theme, theme),
                None => self.finding(
                    ThemeId::KEY,
                    format!("unknown value {raw:?}; expected {}", ThemeId::EXPECTED),
                ),
            }
        }
        if let Some(raw) = self.take::<String>(table, SidebarView::KEY) {
            match SidebarView::parse(&raw) {
                Some(view) => self.accept(SidebarView::KEY, &mut settings.sidebar_view, view),
                None => self.finding(
                    SidebarView::KEY,
                    format!("unknown value {raw:?}; expected \"tree\" or \"recent\""),
                ),
            }
        }
        self.value(table, "iterm_focus", &mut settings.iterm_focus);
        if let Some(raw) = self.take::<String>(table, AutomaticLocalTerminals::KEY) {
            match AutomaticLocalTerminals::parse(&raw) {
                Some(policy) => self.accept(
                    AutomaticLocalTerminals::KEY,
                    &mut settings.automatic_local_terminals,
                    policy,
                ),
                None => self.finding(
                    AutomaticLocalTerminals::KEY,
                    format!(
                        "unknown value {raw:?}; expected \"on\", \"off\" or \"default_branch_only\""
                    ),
                ),
            }
        }
        if let Some(raw) = self.take::<String>(table, "title_model") {
            match raw.split_once('/') {
                Some((provider, model))
                    if !provider.trim().is_empty() && !model.trim().is_empty() =>
                {
                    let model = format!("{}/{}", provider.trim(), model.trim());
                    self.accept("title_model", &mut settings.title_model, Some(model));
                }
                _ => self.finding("title_model", format!("{raw:?} is not provider/model")),
            }
        }
        self.value(table, "branch_prefix", &mut settings.branch_prefix);
        self.value(
            table,
            "save_uncommitted_work",
            &mut settings.save_uncommitted_work,
        );
        if let Some(roots) = self.take_array::<String>(table, "picker_roots", "a string") {
            let roots = roots.iter().map(|root| expand_tilde(root)).collect();
            self.accept("picker_roots", &mut settings.picker_roots, roots);
        }
        if let Some(accounts) = self.take_array::<ovrcr_protocol::CursorCloudAccount>(
            table,
            "cursor_cloud_accounts",
            "a named cloud account policy",
        ) {
            let mut valid = Vec::new();
            for account in accounts {
                if account.validate().is_err()
                    || valid
                        .iter()
                        .any(|a: &ovrcr_protocol::CursorCloudAccount| a.name == account.name)
                {
                    self.finding(
                        "cursor_cloud_accounts",
                        "invalid or duplicate cloud account policy; ignored".into(),
                    );
                } else {
                    valid.push(account);
                }
            }
            self.accept(
                "cursor_cloud_accounts",
                &mut settings.cursor_cloud_accounts,
                valid,
            );
        }
        self.drop_unknown_fields(table, "agents", element_fields("agents"));
        if let Some(agents) =
            self.take_array::<AgentOverride>(table, "agents", "a table { name, argv }")
        {
            self.accept("agents", &mut settings.agents, agents);
        }
        self.drop_unknown_fields(table, "launch_choices", element_fields("launch_choices"));
        if let Some(choices) = self.take_table::<DocumentLaunchChoice>(
            table,
            "launch_choices",
            "a table { kind, preset, model_policy }",
        ) {
            let mut accepted = BTreeMap::new();
            for (project, choice) in choices {
                let key = dotted_child("launch_choices", &project);
                let choice = match choice.into_choice() {
                    Ok(choice) => choice,
                    Err((field, message)) => {
                        self.finding(&(key + field), message.into());
                        continue;
                    }
                };
                let valid = match &choice {
                    LaunchChoice::Terminal => true,
                    LaunchChoice::Agent { model_policy, .. } => model_policy.is_valid(),
                };
                if valid {
                    accepted.insert(project, choice);
                } else {
                    self.finding(
                        &(key + ".model_policy"),
                        "expected HarnessDefault or a nonempty explicit model up to 256 bytes"
                            .into(),
                    );
                }
            }
            self.accept("launch_choices", &mut settings.launch_choices, accepted);
        }
        if let Some(mut quota) = self.take::<toml::Table>(table, "quota") {
            self.value(&mut quota, "quota.enabled", &mut settings.quota.enabled);
            if let Some(mut claude) = self.take::<toml::Table>(&mut quota, "quota.claude") {
                self.value(
                    &mut claude,
                    "quota.claude.probe",
                    &mut settings.quota.claude_probe,
                );
                self.unknown(claude, "quota.claude.");
            }
            self.native(&mut quota, "quota.codex", &mut settings.quota.codex);
            self.native(&mut quota, "quota.grok", &mut settings.quota.grok);
            self.native(&mut quota, "quota.agy", &mut settings.quota.agy);
            if let Some(mut cursor) = self.take::<toml::Table>(&mut quota, "quota.cursor") {
                self.value(
                    &mut cursor,
                    "quota.cursor.dashboard",
                    &mut settings.quota.cursor.dashboard,
                );
                let explicit_path = cursor.contains_key("state_db");
                if let Some(path) = self.take::<PathBuf>(&mut cursor, "quota.cursor.state_db") {
                    if path.is_absolute() {
                        self.accept(
                            "quota.cursor.state_db",
                            &mut settings.quota.cursor.state_db,
                            Some(path),
                        );
                    } else {
                        self.finding("quota.cursor.state_db", "expected an absolute path".into());
                        // A malformed explicit path must never select the default account.
                        settings.quota.cursor.dashboard = false;
                    }
                } else if explicit_path {
                    settings.quota.cursor.dashboard = false;
                }
                self.unknown(cursor, "quota.cursor.");
            }
            self.unknown(quota, "quota.");
        }
        if let Some(mut remote) = self.take::<toml::Table>(table, "remote") {
            self.value(&mut remote, "remote.enabled", &mut settings.remote.enabled);
            if let Some(port) = self.take::<i64>(&mut remote, "remote.port") {
                match u16::try_from(port).ok().filter(|port| *port >= 1024) {
                    Some(port) => self.accept("remote.port", &mut settings.remote.port, port),
                    None => self.finding(
                        "remote.port",
                        "expected an integer from 1024 to 65535".into(),
                    ),
                }
            }
            if let Some(login) = self.take::<String>(&mut remote, "remote.login") {
                let login = login.trim().to_owned();
                if login.len() > 320 || login.chars().any(char::is_control) {
                    self.finding(
                        "remote.login",
                        "expected a Tailscale login or an empty string".into(),
                    );
                } else if login.is_empty() {
                    self.accept("remote.login", &mut settings.remote.login, None);
                } else {
                    self.accept("remote.login", &mut settings.remote.login, Some(login));
                }
            }
            self.unknown(remote, "remote.");
        }
        if let Some(mut delegation) = self.take::<toml::Table>(table, "delegation") {
            if let Some(value) =
                self.take::<u64>(&mut delegation, "delegation.progress_deadline_ms")
            {
                if (1..=86_400_000).contains(&value) {
                    self.accept(
                        "delegation.progress_deadline_ms",
                        &mut settings.delegation.progress_deadline_ms,
                        value,
                    );
                } else {
                    self.finding(
                        "delegation.progress_deadline_ms",
                        "expected an integer from 1 to 86400000".into(),
                    );
                }
            }
            self.value(
                &mut delegation,
                "delegation.enabled",
                &mut settings.delegation.enabled,
            );
            if let Some(harnesses) =
                self.take::<Vec<DelegationHarness>>(&mut delegation, "delegation.allowed_harnesses")
            {
                if harnesses.len() <= 4 {
                    self.accept(
                        "delegation.allowed_harnesses",
                        &mut settings.delegation.allowed_harnesses,
                        harnesses,
                    );
                } else {
                    self.finding(
                        "delegation.allowed_harnesses",
                        "expected at most four harness names".into(),
                    );
                }
            }
            if let Some(models) =
                self.take::<Vec<String>>(&mut delegation, "delegation.allowed_models")
            {
                if models.len() <= 256 && models.iter().all(|v| DelegationSettings::valid_model(v))
                {
                    self.accept(
                        "delegation.allowed_models",
                        &mut settings.delegation.allowed_models,
                        models,
                    );
                } else {
                    self.finding(
                        "delegation.allowed_models",
                        "expected at most 256 backend/model strings".into(),
                    );
                }
            }
            self.value(
                &mut delegation,
                "delegation.default_harness",
                &mut settings.delegation.default_harness,
            );
            if let Some(model) = self.take::<String>(&mut delegation, "delegation.default_model") {
                if DelegationSettings::valid_model(&model) {
                    self.accept(
                        "delegation.default_model",
                        &mut settings.delegation.default_model,
                        Some(model),
                    );
                } else {
                    self.finding(
                        "delegation.default_model",
                        "expected a backend/model string".into(),
                    );
                }
            }
            if let Some(limit) = self.take::<u16>(&mut delegation, "delegation.max_live_children") {
                if (1..=50).contains(&limit) {
                    self.accept(
                        "delegation.max_live_children",
                        &mut settings.delegation.max_live_children,
                        limit,
                    );
                } else {
                    self.finding(
                        "delegation.max_live_children",
                        "expected an integer from 1 to 50".into(),
                    );
                }
            }
            if let Some(limit) =
                self.take::<u32>(&mut delegation, "delegation.max_execution_attempts")
            {
                if limit > 0 {
                    self.accept(
                        "delegation.max_execution_attempts",
                        &mut settings.delegation.max_execution_attempts,
                        Some(limit),
                    );
                } else {
                    self.finding(
                        "delegation.max_execution_attempts",
                        "expected a positive integer".into(),
                    );
                }
            }
            self.unknown(delegation, "delegation.");
        }
        if let Some(mut operator) = self.take::<toml::Table>(table, "operator") {
            if let Some(value) = self.take::<bool>(&mut operator, "operator.sidebar") {
                self.accept("operator.sidebar", &mut settings.operator.sidebar, value);
            }
            if let Some(value) = self.take::<ovrcr_protocol::OperatorThinkingLevel>(
                &mut operator,
                "operator.thinking_level",
            ) {
                self.accept(
                    "operator.thinking_level",
                    &mut settings.operator.thinking_level,
                    value,
                );
            }
            if let Some(value) = self.take::<String>(&mut operator, "operator.model") {
                if ovrcr_protocol::DelegationSettings::valid_model(&value) {
                    self.accept("operator.model", &mut settings.operator.model, Some(value));
                } else {
                    self.finding(
                        "operator.model",
                        "expected a provider/model identifier".into(),
                    );
                }
            }
            if let Some(provider_models) = self.take_table::<String>(
                &mut operator,
                "operator.provider_models",
                "a model identifier",
            ) {
                let was_empty = provider_models.is_empty();
                let mut accepted = BTreeMap::new();
                for (provider, model_id) in provider_models {
                    let key = dotted_child("operator.provider_models", &provider);
                    if let Err(err) = ovrcr_protocol::validate_operator_provider_key(&provider) {
                        self.finding(&key, format!("{err}; expected a model identifier"));
                        continue;
                    }
                    if ovrcr_protocol::validate_operator_model_id(&model_id).is_err() {
                        self.finding(&key, "expected a model identifier".into());
                        continue;
                    }
                    accepted.insert(provider, model_id);
                }
                if was_empty || !accepted.is_empty() {
                    self.accept(
                        "operator.provider_models",
                        &mut settings.operator.provider_models,
                        accepted,
                    );
                }
            }
            self.unknown(operator, "operator.");
        }
        if let Some(mut resources) = self.take::<toml::Table>(table, "resources") {
            if let Some(value) = self.take::<bool>(&mut resources, "resources.sidebar") {
                self.accept("resources.sidebar", &mut settings.resources.sidebar, value);
            }
            self.unknown(resources, "resources.");
        }
        self.unknown(std::mem::take(table), "");
    }

    fn native(&mut self, table: &mut toml::Table, key: &str, native: &mut NativeCommand) {
        if let Some(mut command) = self.take::<toml::Table>(table, key) {
            self.value(&mut command, &format!("{key}.command"), &mut native.command);
            if let Some(home) = self.take::<PathBuf>(&mut command, &format!("{key}.home")) {
                self.accept(&format!("{key}.home"), &mut native.home, Some(home));
            }
            self.unknown(command, &format!("{key}."));
        }
    }

    /// Read `key` into `slot`, or keep the default and record a finding.
    fn value<T: DeserializeOwned>(&mut self, table: &mut toml::Table, key: &str, slot: &mut T) {
        if let Some(value) = self.take(table, key) {
            self.accept(key, slot, value);
        }
    }

    fn accept<T>(&mut self, key: &str, slot: &mut T, value: T) {
        *slot = value;
        self.set.insert(key.to_owned());
    }

    /// Remove the last segment of dotted `key` from `table` and convert it.
    fn take<T: DeserializeOwned>(&mut self, table: &mut toml::Table, key: &str) -> Option<T> {
        let name = key.rsplit('.').next().unwrap_or(key);
        let value = table.remove(name)?;
        match value.try_into() {
            Ok(value) => Some(value),
            Err(error) => {
                let error: toml::de::Error = error;
                self.finding(key, error.message().to_owned());
                None
            }
        }
    }

    /// Read array setting `key` element by element. A wrong-typed element is
    /// dropped with a finding naming `key[index]`; siblings stay. Any other
    /// element error still rejects the whole collection, one finding on `key`.
    fn take_array<T: DeserializeOwned>(
        &mut self,
        table: &mut toml::Table,
        key: &str,
        expected: &str,
    ) -> Option<Vec<T>> {
        let value = remove(table, key)?;
        let toml::Value::Array(items) = value.clone() else {
            self.finding(key, deserialize_message::<Vec<T>>(value));
            return None;
        };
        self.collect_array(key, value, items, expected)
    }

    /// Read table setting `key` entry by entry. A wrong-typed entry is dropped
    /// with a finding naming `key.name`; siblings stay. Any other entry error
    /// still rejects the whole table, one finding on `key`.
    fn take_table<T: DeserializeOwned>(
        &mut self,
        table: &mut toml::Table,
        key: &str,
        expected: &str,
    ) -> Option<BTreeMap<String, T>> {
        let value = remove(table, key)?;
        let toml::Value::Table(entries) = value.clone() else {
            self.finding(key, deserialize_message::<BTreeMap<String, T>>(value));
            return None;
        };
        self.collect_table(key, value, entries, expected)
    }

    fn collect_array<T: DeserializeOwned>(
        &mut self,
        key: &str,
        original: toml::Value,
        items: Vec<toml::Value>,
        expected: &str,
    ) -> Option<Vec<T>> {
        let mut kept = Vec::new();
        let mut wrong = Vec::new();
        for (index, item) in items.iter().enumerate() {
            match item.clone().try_into::<T>() {
                Ok(value) => kept.push(value),
                Err(error) => {
                    let message = de_message(error);
                    if is_wrong_type(&message) {
                        wrong.push((index, element_message(message, expected)));
                    } else {
                        self.finding(key, deserialize_message::<Vec<T>>(original));
                        return None;
                    }
                }
            }
        }
        for (index, message) in wrong {
            self.finding_at(
                format!("{key}[{index}]"),
                self.line_at_index(key, index),
                message,
            );
        }
        (!kept.is_empty() || items.is_empty()).then_some(kept)
    }

    fn collect_table<T: DeserializeOwned>(
        &mut self,
        key: &str,
        original: toml::Value,
        entries: toml::Table,
        expected: &str,
    ) -> Option<BTreeMap<String, T>> {
        let mut kept = BTreeMap::new();
        let mut wrong = Vec::new();
        for (name, item) in &entries {
            match item.clone().try_into::<T>() {
                Ok(value) => {
                    kept.insert(name.clone(), value);
                }
                Err(error) => {
                    let message = de_message(error);
                    if is_wrong_type(&message) {
                        wrong.push((name.clone(), element_message(message, expected)));
                    } else {
                        self.finding(key, deserialize_message::<BTreeMap<String, T>>(original));
                        return None;
                    }
                }
            }
        }
        for (name, message) in &wrong {
            let display = dotted_child(key, name);
            let line = self.line(&display);
            self.finding_at(display, line, message.clone());
        }
        (!kept.is_empty() || entries.is_empty()).then_some(kept)
    }

    fn finding_at(&mut self, key: String, line: Option<u32>, message: String) {
        self.findings.push(SettingsFinding {
            key: Some(key),
            message,
            line,
        });
    }

    fn line_at_index(&self, key: &str, index: usize) -> Option<u32> {
        let mut path = write::parse_path(key)?;
        path.push(Segment::Index(index));
        self.line_path(&path)
    }

    /// Remove fields an element of a list or table setting `key` does not
    /// define, each as its own finding, so one unknown field never resets the
    /// whole collection.
    fn drop_unknown_fields(&mut self, table: &mut toml::Table, key: &str, known: &[&str]) {
        let mut elements: Vec<(String, Segment, &mut toml::Table)> = Vec::new();
        match table.get_mut(key) {
            Some(toml::Value::Array(rows)) => {
                for (index, row) in rows.iter_mut().enumerate() {
                    if let toml::Value::Table(fields) = row {
                        elements.push((format!("{key}[{index}]"), Segment::Index(index), fields));
                    }
                }
            }
            Some(toml::Value::Table(entries)) => {
                for (name, entry) in entries.iter_mut() {
                    if let toml::Value::Table(fields) = entry {
                        elements.push((
                            format!("{key}.{name}"),
                            Segment::Key(name.clone()),
                            fields,
                        ));
                    }
                }
            }
            _ => return,
        }
        let mut unknown = Vec::new();
        for (display, element, fields) in elements {
            fields.retain(|field, _| {
                let keep = known.contains(&field);
                if !keep {
                    unknown.push((
                        format!("{display}.{field}"),
                        vec![
                            Segment::Key(key.to_owned()),
                            element.clone(),
                            Segment::Key(field.to_owned()),
                        ],
                    ));
                }
                keep
            });
        }
        for (display, path) in unknown {
            let line = self.line_path(&path);
            self.findings.push(SettingsFinding {
                key: Some(display),
                message: "unknown setting; ignored".into(),
                line,
            });
        }
    }

    fn unknown(&mut self, table: toml::Table, prefix: &str) {
        for name in table.keys() {
            self.finding(
                &format!("{prefix}{name}"),
                "unknown setting; ignored".into(),
            );
        }
    }

    fn finding(&mut self, key: &str, message: String) {
        let line = self.line(key);
        self.findings.push(SettingsFinding {
            key: Some(key.to_owned()),
            message,
            line,
        });
    }

    fn line(&self, key: &str) -> Option<u32> {
        self.line_path(&write::parse_path(key)?)
    }

    /// Line of the last key on `path`, through tables, `[[array]]` tables and
    /// inline arrays of inline tables.
    fn line_path(&self, path: &[Segment]) -> Option<u32> {
        let mut table: &dyn toml_edit::TableLike = self.spans.as_ref()?.as_table();
        let mut item: Option<&toml_edit::Item> = None;
        let mut span = None;
        for (at, segment) in path.iter().enumerate() {
            match segment {
                Segment::Key(name) => {
                    if let Some(item) = item {
                        table = item.as_table_like()?;
                    }
                    let (key, next) = table.get_key_value(name)?;
                    span = key.span().or_else(|| next.span());
                    item = Some(next);
                }
                Segment::Index(index) => {
                    let array = item.take()?;
                    if let Some(tables) = array.as_array_of_tables() {
                        let element = tables.get(*index)?;
                        span = element.span().or(span);
                        table = element as &dyn toml_edit::TableLike;
                    } else {
                        let element = array.as_array()?.get(*index)?;
                        span = element.span().or(span);
                        if let Some(inline) = element.as_inline_table() {
                            table = inline;
                        } else if at + 1 != path.len() {
                            return None;
                        }
                    }
                }
            }
        }
        span.map(|span| line_at(self.text, span.start))
    }
}

#[derive(Clone)]
enum Segment {
    Key(String),
    Index(usize),
}

/// The document's spelling of a launch choice. Older Agent rows omit `model_policy`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentLaunchChoice {
    kind: DocumentLaunchKind,
    preset: Option<String>,
    model_policy: Option<AgentModelPolicy>,
}

#[derive(Deserialize)]
enum DocumentLaunchKind {
    Terminal,
    Agent,
}

impl DocumentLaunchChoice {
    fn into_choice(self) -> Result<LaunchChoice, (&'static str, &'static str)> {
        match (self.kind, self.preset, self.model_policy) {
            (DocumentLaunchKind::Terminal, None, None) => Ok(LaunchChoice::Terminal),
            (DocumentLaunchKind::Terminal, _, _) => {
                Err(("", "Terminal choices cannot include Agent fields"))
            }
            (DocumentLaunchKind::Agent, Some(preset), model_policy) => Ok(LaunchChoice::Agent {
                preset,
                model_policy: model_policy.unwrap_or_default(),
            }),
            (DocumentLaunchKind::Agent, None, _) => Err((".preset", "Agent preset is required")),
        }
    }
}

fn remove(table: &mut toml::Table, key: &str) -> Option<toml::Value> {
    let name = key.rsplit('.').next().unwrap_or(key);
    table.remove(name)
}

fn de_message(error: toml::de::Error) -> String {
    error.message().to_owned()
}

fn deserialize_message<T: DeserializeOwned>(value: toml::Value) -> String {
    match value.try_into::<T>() {
        Ok(_) => "invalid value".into(),
        Err(error) => de_message(error),
    }
}

/// Serde's type-mismatch wording, as opposed to a missing field or an unknown
/// spelling, which still reject the whole collection.
fn is_wrong_type(message: &str) -> bool {
    message.starts_with("invalid type:")
}

/// Serde names the Rust type (`struct AgentOverride`, `enum DocumentLaunchChoice`).
/// The finding should name the document shape instead.
fn element_message(message: String, expected: &str) -> String {
    if (message.contains("struct ") || message.contains("enum "))
        && let Some((head, _)) = message.split_once(", expected ")
    {
        return format!("{head}, expected {expected}");
    }
    message
}

/// `parent.name`, quoting `name` when it is not a bare key so `parse_path` can
/// round-trip a project such as `my.project`.
fn dotted_child(parent: &str, name: &str) -> String {
    format!("{parent}.{}", toml_edit::Key::new(name))
}

fn line_at(text: &str, offset: usize) -> u32 {
    text[..offset.min(text.len())].matches('\n').count() as u32 + 1
}

fn expand_tilde(path: &str) -> PathBuf {
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"))
    };
    if path == "~" {
        home()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(path)
    }
}

/// Rows from the settings catalog, in the order `docs/dashboard.md` documents.
fn rows(settings: &Settings, set: &HashSet<String>) -> Vec<SettingRow> {
    let owned;
    let defaults = if set.is_empty() {
        settings
    } else {
        owned = defaults();
        &owned
    };
    ovrcr_protocol::setting_rows(settings, defaults, set)
}

fn element_fields(path: &str) -> &'static [&'static str] {
    ovrcr_protocol::element_fields(path)
        .unwrap_or_else(|| panic!("{path} has no element fields in the settings catalog"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> SettingsReport {
        parse(Path::new("dashboard.toml"), text)
    }

    #[test]
    fn cursor_cloud_profiles_are_typed_and_fail_closed() {
        let report = read(
            "cursor_cloud_accounts = [{ name = 'work', keychain_service = 'ovrcr.cursor', keychain_account = 'work', model = 'composer-2.5', repositories = ['https://github.com/acme/app'], owners = [], bridge_archive = '/tmp/bridge.tar.gz' }]\n",
        );
        assert_eq!(report.settings.cursor_cloud_accounts.len(), 1);
        assert_eq!(report.settings.cursor_cloud_accounts[0].name, "work");
        let invalid = read("cursor_cloud_accounts = [{ name = 'work', model = 'auto' }]\n");
        assert!(invalid.settings.cursor_cloud_accounts.is_empty());
        assert!(!invalid.findings.is_empty());
    }

    #[test]
    fn ready_sound_choice_defaults_or_fails_closed_without_changing_opt_ins() {
        for notifications in [false, true] {
            for sound in [false, true] {
                for (raw, choice) in [
                    (None, Some(ReadySoundChoice::Default)),
                    (Some("\"default\""), Some(ReadySoundChoice::Default)),
                    (Some("\"tap\""), Some(ReadySoundChoice::Tap)),
                    (Some("\"chime\""), Some(ReadySoundChoice::Chime)),
                    (Some("\"rise\""), Some(ReadySoundChoice::Rise)),
                    (Some("\"Glass\""), None),
                    (Some("\" tap\""), None),
                    (Some("true"), None),
                    (Some("7"), None),
                    (Some("[\"tap\"]"), None),
                    (Some("{ tap = {} }"), None),
                ] {
                    let mut text = format!(
                        "desktop_notifications = {notifications}\nready_sound = {sound}\nbranch_prefix = 'preserved/'\n"
                    );
                    if let Some(raw) = raw {
                        text.push_str(&format!("ready_sound_choice = {raw}\n"));
                    }
                    let report = read(&text);
                    assert_eq!(report.settings.ready_sound_choice, choice, "{text}");
                    assert_eq!(report.settings.desktop_notifications, notifications);
                    assert_eq!(report.settings.ready_sound, sound);
                    assert_eq!(report.settings.branch_prefix, "preserved/");
                    let row = row(&report, ReadySoundChoice::KEY);
                    assert_eq!(row.value.as_deref(), choice.map(ReadySoundChoice::as_str));
                    assert_eq!(row.default.as_deref(), Some("default"));
                    assert_eq!(
                        row.source,
                        if raw.is_some() {
                            SettingSource::Document
                        } else {
                            SettingSource::Default
                        }
                    );
                    if choice.is_some() {
                        assert!(report.findings.is_empty(), "{:?}", report.findings);
                    } else {
                        assert!(matches!(report.findings.as_slice(), [finding]
                            if finding.key.as_deref() == Some(ReadySoundChoice::KEY)
                                && finding.line == Some(4)));
                    }
                }
            }
        }
    }

    fn row<'a>(report: &'a SettingsReport, key: &str) -> &'a SettingRow {
        report.rows.iter().find(|row| row.key == key).unwrap()
    }

    fn finding(key: &str, line: u32, contains: &str, report: &SettingsReport) {
        let found = &report.findings;
        assert!(
            found.iter().any(|f| f.key.as_deref() == Some(key)
                && f.line == Some(line)
                && f.message.contains(contains)),
            "no finding for {key} at line {line} containing {contains:?}: {found:?}"
        );
    }

    const FULL: &str = r#"desktop_notifications = true
ready_sound = true
iterm_focus = true
theme = "light"
sidebar_view = "recent"
save_uncommitted_work = true
automatic_local_terminals = "off"
title_model = "pi/test"
branch_prefix = "kh/"
picker_roots = ["/tmp/a", "~/b"]
agents = [{ name = "claude", argv = ["claude", "--x"] }]
ready_sound_choice = "chime"
cursor_cloud_accounts = [{ name = "work", keychain_service = "ovrcr.cursor", keychain_account = "work", model = "composer-2.5", repositories = ["https://github.com/acme/app"], owners = [], bridge_archive = "/tmp/sdk.tar.gz" }]
[launch_choices.ovrcr]
kind = "Agent"
preset = "claude"

[launch_choices.notes]
kind = "Terminal"

[quota]
enabled = true

[quota.claude]
probe = true

[quota.codex]
command = "/opt/codex"
home = "/tmp/codex-home"

[quota.grok]
command = "/opt/grok"

[quota.agy]
command = "/opt/agy"
home = "/tmp/agy-home"

[quota.cursor]
dashboard = true
state_db = "/tmp/cursor/state.vscdb"

[resources]
sidebar = true

[operator]
model = "openai/chat-model"
provider_models = { anthropic = "claude-sonnet-4-5" }
thinking_level = "low"
sidebar = true

[delegation]
progress_deadline_ms = 12345
enabled = true
allowed_harnesses = ["pi", "codex"]
allowed_models = ["test/model"]
default_harness = "pi"
default_model = "test/model"
max_live_children = 6
max_execution_attempts = 2

[remote]
enabled = true
port = 8787
login = "owner@example.com"
"#;

    #[test]
    fn progress_deadline_accepts_only_bounded_positive_milliseconds() {
        for value in [1, 86_400_000] {
            let report = read(&format!("[delegation]\nprogress_deadline_ms = {value}\n"));
            assert!(report.findings.is_empty());
            assert_eq!(report.settings.delegation.progress_deadline_ms, value);
        }
        for value in ["0", "86400001", "-1", "\"soon\""] {
            let report = read(&format!("[delegation]\nprogress_deadline_ms = {value}\n"));
            assert_eq!(report.findings.len(), 1);
            assert_eq!(
                report.findings[0].key.as_deref(),
                Some("delegation.progress_deadline_ms")
            );
            assert_eq!(report.settings.delegation.progress_deadline_ms, 300000);
        }
    }

    #[test]
    fn save_uncommitted_work_defaults_off() {
        let report = read("");
        let row = row(&report, "save_uncommitted_work");
        assert_eq!(row.value.as_deref(), Some("false"));
        assert_eq!(row.source, SettingSource::Default);
        assert_eq!(row.owner, SettingOwner::Server);
        assert_eq!(
            row.off_state.as_deref(),
            Some(ovrcr_protocol::SAVE_UNCOMMITTED_WORK_OFF)
        );
    }

    #[test]
    fn full_document_sets_every_setting_with_document_source() {
        let report = read(FULL);
        assert_eq!(report.findings, vec![]);
        let settings = &report.settings;
        assert!(settings.desktop_notifications && settings.ready_sound);
        assert_eq!(settings.ready_sound_choice, Some(ReadySoundChoice::Chime));
        assert!(settings.iterm_focus);
        assert_eq!(settings.theme, ThemeId::Light);
        assert_eq!(settings.sidebar_view, SidebarView::Recent);
        assert!(settings.save_uncommitted_work);
        assert_eq!(
            settings.automatic_local_terminals,
            AutomaticLocalTerminals::Off
        );
        assert_eq!(settings.title_model.as_deref(), Some("pi/test"));
        assert_eq!(settings.branch_prefix, "kh/");
        assert_eq!(settings.picker_roots[0], PathBuf::from("/tmp/a"));
        assert!(!settings.picker_roots[1].starts_with("~"));
        assert_eq!(
            settings.agents,
            vec![AgentOverride {
                name: "claude".into(),
                argv: vec!["claude".into(), "--x".into()]
            }]
        );
        assert_eq!(
            settings.launch_choices["ovrcr"],
            LaunchChoice::Agent {
                preset: "claude".into(),
                model_policy: AgentModelPolicy::HarnessDefault,
            }
        );
        assert_eq!(settings.launch_choices["notes"], LaunchChoice::Terminal);
        assert!(settings.quota.enabled);
        assert!(settings.quota.claude_probe);
        assert!(settings.resources.sidebar);
        assert_eq!(settings.quota.codex.command, PathBuf::from("/opt/codex"));
        assert_eq!(
            settings.quota.codex.home,
            Some(PathBuf::from("/tmp/codex-home"))
        );
        assert_eq!(settings.quota.grok.command, PathBuf::from("/opt/grok"));
        assert_eq!(settings.quota.grok.home, None);
        assert_eq!(settings.quota.agy.command, PathBuf::from("/opt/agy"));
        assert_eq!(
            settings.quota.agy.home,
            Some(PathBuf::from("/tmp/agy-home"))
        );
        assert_eq!(settings.delegation.progress_deadline_ms, 12345);
        assert!(settings.delegation.enabled);
        assert_eq!(
            settings.delegation.allowed_harnesses,
            [DelegationHarness::Pi, DelegationHarness::Codex]
        );
        assert_eq!(settings.delegation.allowed_models, ["test/model"]);
        assert_eq!(settings.delegation.default_harness, DelegationHarness::Pi);
        assert_eq!(
            settings.delegation.default_model.as_deref(),
            Some("test/model")
        );
        assert_eq!(settings.delegation.max_live_children, 6);
        assert_eq!(settings.delegation.max_execution_attempts, Some(2));
        assert!(settings.remote.enabled);
        assert_eq!(settings.remote.port, 8787);
        assert_eq!(settings.remote.login.as_deref(), Some("owner@example.com"));
        for row in &report.rows {
            let expected = if row.key == "quota.grok.home" {
                SettingSource::Default
            } else {
                SettingSource::Document
            };
            assert_eq!(row.source, expected, "{}", row.key);
            assert_eq!(row.off_state, None, "{}", row.key);
        }
        assert_eq!(row(&report, "ready_sound").value.as_deref(), Some("true"));
        assert_eq!(
            row(&report, "title_model").value.as_deref(),
            Some("pi/test")
        );
        assert_eq!(row(&report, "quota.grok.home").value, None);
    }

    #[test]
    fn launch_choices_round_trip_default_and_explicit_model_policies() {
        let report = read(
            "[launch_choices.old]\nkind = 'Agent'\npreset = 'claude'\n\
             [launch_choices.default]\nkind = 'Agent'\npreset = 'claude'\nmodel_policy = 'HarnessDefault'\n\
             [launch_choices.explicit]\nkind = 'Agent'\npreset = 'claude'\nmodel_policy = { Explicit = 'fixture-model' }\n",
        );

        assert!(report.findings.is_empty(), "{:?}", report.findings);
        let choices = row(&report, "launch_choices").value.as_deref().unwrap();
        assert!(choices.contains("HarnessDefault"), "{choices}");
        assert!(choices.contains("fixture-model"), "{choices}");
        assert!(choices.contains("old"), "{choices}");
    }

    #[test]
    fn invalid_explicit_cursor_database_never_selects_default_account() {
        for raw in ["7", "'relative/state.vscdb'"] {
            let report = read(&format!("[quota.cursor]\ndashboard=true\nstate_db={raw}\n"));
            assert!(!report.settings.quota.cursor.dashboard);
            assert!(
                report
                    .findings
                    .iter()
                    .any(|finding| finding.key.as_deref() == Some("quota.cursor.state_db"))
            );
        }
        let report = read("[quota.cursor]\ndashboard=true\nstate_db='/tmp/cursor.vscdb'\n");
        assert!(report.settings.quota.cursor.dashboard);
        assert_eq!(
            report.settings.quota.cursor.state_db.as_deref(),
            Some(Path::new("/tmp/cursor.vscdb"))
        );
        assert!(report.findings.is_empty());
    }

    #[test]
    fn empty_document_is_all_defaults_and_consent_settings_say_how_to_turn_on() {
        let report = read("");
        assert_eq!(report.findings, vec![]);
        assert_eq!(report.settings, defaults());
        assert!(
            report
                .rows
                .iter()
                .all(|row| row.source == SettingSource::Default)
        );
        let off: Vec<_> = report
            .rows
            .iter()
            .filter_map(|row| {
                row.off_state
                    .as_deref()
                    .map(|text| (row.key.as_str(), text))
            })
            .collect();
        assert_eq!(
            off,
            vec![
                ("desktop_notifications", DESKTOP_NOTIFICATIONS_OFF),
                ("iterm_focus", ITERM_FOCUS_OFF),
                (
                    "save_uncommitted_work",
                    ovrcr_protocol::SAVE_UNCOMMITTED_WORK_OFF
                ),
                ("title_model", TITLES_OFF),
                (
                    "quota.claude.probe",
                    ovrcr_protocol::CLAUDE_PROBE_DESCRIPTION
                ),
                (
                    "quota.cursor.dashboard",
                    ovrcr_protocol::CURSOR_QUOTA_DESCRIPTION
                ),
                ("remote.enabled", ovrcr_protocol::REMOTE_OFF),
            ]
        );
        let keys: Vec<_> = report.rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "desktop_notifications",
                "ready_sound",
                "ready_sound_choice",
                "iterm_focus",
                "theme",
                "sidebar_view",
                "automatic_local_terminals",
                "save_uncommitted_work",
                "branch_prefix",
                "picker_roots",
                "title_model",
                "quota.enabled",
                "quota.claude.probe",
                "quota.codex.command",
                "quota.codex.home",
                "quota.grok.command",
                "quota.grok.home",
                "quota.agy.command",
                "quota.agy.home",
                "quota.cursor.dashboard",
                "quota.cursor.state_db",
                "resources.sidebar",
                "agents",
                "cursor_cloud_accounts",
                "launch_choices",
                "operator.model",
                "operator.provider_models",
                "operator.thinking_level",
                "operator.sidebar",
                "delegation.progress_deadline_ms",
                "delegation.enabled",
                "delegation.allowed_harnesses",
                "delegation.allowed_models",
                "delegation.default_harness",
                "delegation.default_model",
                "delegation.max_live_children",
                "delegation.max_execution_attempts",
                "remote.enabled",
                "remote.port",
                "remote.login",
            ]
        );
    }

    #[test]
    fn one_wrong_type_defaults_only_that_setting_with_one_finding() {
        let text = FULL.replace("ready_sound = true", "ready_sound = \"yes\"");
        let report = read(&text);
        let mut expected = read(FULL).settings;
        expected.ready_sound = false;
        assert_eq!(report.settings, expected);
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        finding("ready_sound", 2, "", &report);
        assert_eq!(row(&report, "ready_sound").source, SettingSource::Default);
        assert_eq!(
            row(&report, "branch_prefix").source,
            SettingSource::Document
        );
    }

    #[test]
    fn nested_wrong_type_reports_dotted_key_and_line() {
        let text = FULL.replace("command = \"/opt/codex\"", "command = 7");
        let report = read(&text);
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        finding("quota.codex.command", 28, "expected path", &report);
        assert_eq!(report.settings.quota.codex.command, PathBuf::from("codex"));
        assert_eq!(
            report.settings.quota.codex.home,
            Some(PathBuf::from("/tmp/codex-home"))
        );
        assert!(report.settings.quota.enabled);
    }

    #[test]
    fn unknown_keys_are_findings_and_ignored() {
        let report = read(
            "ready_sund = true\n[quota]\nenabeld = true\n[quota.codex]\nhom = '/x'\n[quota.agy]\nhom = '/y'\n",
        );
        assert_eq!(report.settings, defaults());
        assert_eq!(report.findings.len(), 4, "{:?}", report.findings);
        finding("ready_sund", 1, "unknown setting", &report);
        finding("quota.enabeld", 3, "unknown setting", &report);
        finding("quota.codex.hom", 5, "unknown setting", &report);
        finding("quota.agy.hom", 7, "unknown setting", &report);
    }

    #[test]
    fn unknown_field_in_a_launch_choice_keeps_the_choice() {
        let report = read(
            "[launch_choices.p]\nkind = \"Agent\"\npreset = \"x\"\nextra = 42\n\n[launch_choices.q]\nkind = \"Terminal\"\n",
        );
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        finding(
            "launch_choices.p.extra",
            4,
            "unknown setting; ignored",
            &report,
        );
        assert_eq!(
            report.settings.launch_choices["p"],
            LaunchChoice::Agent {
                preset: "x".into(),
                model_policy: AgentModelPolicy::HarnessDefault,
            }
        );
        assert_eq!(report.settings.launch_choices["q"], LaunchChoice::Terminal);
        assert_eq!(
            row(&report, "launch_choices").source,
            SettingSource::Document
        );
    }

    #[test]
    fn unknown_field_in_an_agents_row_keeps_the_row() {
        let report = read(
            "[[agents]]\nname = \"a\"\nargv = [\"a\"]\n\n[[agents]]\nname = \"b\"\nargv = [\"b\"]\nextra = true\n",
        );
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        finding("agents[1].extra", 8, "unknown setting; ignored", &report);
        let names: Vec<_> = report
            .settings
            .agents
            .iter()
            .map(|agent| agent.name.as_str())
            .collect();
        assert_eq!(names, ["a", "b"]);

        let report = read("agents = [{ name = \"a\", argv = [\"a\"], extra = 1 }]\n");
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        finding("agents[0].extra", 1, "unknown setting; ignored", &report);
        assert_eq!(report.settings.agents.len(), 1);
    }

    /// A wrong-typed element is not the collection and not a silent skip.
    #[test]
    fn wrong_typed_element_drops_only_that_element_with_a_finding_naming_it() {
        let report = read(
            "\
ready_sound = true
picker_roots = [\"/tmp/kept\", 7, \"/tmp/also\"]
agents = [{ name = \"kept\", argv = [\"kept\"] }, \"nope\", { name = \"also\", argv = [\"also\"] }]
launch_choices = { kept = { kind = \"Terminal\" }, bad = \"nope\" }
",
        );

        assert!(report.settings.ready_sound);
        assert_eq!(
            report.settings.picker_roots,
            vec![PathBuf::from("/tmp/kept"), PathBuf::from("/tmp/also")]
        );
        let names: Vec<_> = report
            .settings
            .agents
            .iter()
            .map(|agent| agent.name.as_str())
            .collect();
        assert_eq!(names, ["kept", "also"]);
        assert_eq!(
            report.settings.launch_choices,
            [("kept".to_owned(), LaunchChoice::Terminal)]
                .into_iter()
                .collect()
        );
        assert_eq!(row(&report, "picker_roots").source, SettingSource::Document);
        assert_eq!(row(&report, "agents").source, SettingSource::Document);
        assert_eq!(
            row(&report, "launch_choices").source,
            SettingSource::Document
        );

        assert_eq!(report.findings.len(), 3, "{:?}", report.findings);
        finding(
            "picker_roots[1]",
            2,
            "invalid type: integer `7`, expected a string",
            &report,
        );
        finding(
            "agents[1]",
            3,
            r#"invalid type: string "nope", expected a table { name, argv }"#,
            &report,
        );
        finding(
            "launch_choices.bad",
            4,
            r#"invalid type: string "nope", expected a table { kind, preset, model_policy }"#,
            &report,
        );
        assert!(
            report.findings.iter().all(|found| {
                !matches!(
                    found.key.as_deref(),
                    Some("picker_roots" | "agents" | "launch_choices")
                )
            }),
            "a wrong-typed element must not wipe its collection: {:?}",
            report.findings
        );
    }

    /// A map key that itself contains a dot is one path step. Splitting the
    /// finding key on `.` looks up `my` and then `project` and misses the line.
    #[test]
    fn quoted_dotted_launch_choice_finding_names_that_line() {
        let report = read(
            "\
# kept
ready_sound = true
[launch_choices]
\"my.project\" = { kind = 7 }
plain = { kind = \"Terminal\" }
",
        );
        assert_eq!(
            report.settings.launch_choices.get("plain"),
            Some(&LaunchChoice::Terminal)
        );
        finding("launch_choices.\"my.project\"", 4, "invalid type", &report);
    }

    /// Unknown fields already walk structured path steps, so a dotted project
    /// key keeps the field's line. This locks that line while path parsing
    /// moves to `parse_path`.
    #[test]
    fn quoted_dotted_launch_choice_unknown_field_keeps_its_line() {
        let report = read(
            "\
[launch_choices.\"my.project\"]
kind = \"Terminal\"
extra = 1
",
        );
        assert_eq!(
            report.settings.launch_choices.get("my.project"),
            Some(&LaunchChoice::Terminal)
        );
        finding(
            "launch_choices.my.project.extra",
            3,
            "unknown setting; ignored",
            &report,
        );
    }

    #[test]
    fn unknown_enum_spelling_is_a_finding_not_a_silent_default() {
        let report = read("ready_sound = true\nautomatic_local_terminals = \"always\"\n");
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        finding(AutomaticLocalTerminals::KEY, 2, "\"always\"", &report);
        assert_eq!(
            report.settings.automatic_local_terminals,
            AutomaticLocalTerminals::DefaultBranchOnly
        );
        assert!(report.settings.ready_sound);

        let report = read("[launch_choices.p]\nkind = \"Shell\"\n");
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        finding("launch_choices", 1, "Shell", &report);
    }

    #[test]
    fn title_model_must_be_provider_slash_model() {
        let report = read("title_model = \"pi\"\n");
        finding("title_model", 1, "provider/model", &report);
        assert_eq!(report.settings.title_model, None);
        assert_eq!(
            row(&report, "title_model").off_state.as_deref(),
            Some(TITLES_OFF)
        );
    }

    #[test]
    fn unparseable_document_is_all_defaults_with_one_document_finding() {
        let report = read("ready_sound = true\nnot = toml {\n");
        assert_eq!(report.settings, defaults());
        assert_eq!(report.findings.len(), 1);
        let finding = &report.findings[0];
        assert_eq!(finding.key, None);
        assert_eq!(finding.line, Some(2));
        assert!(finding.message.contains("not valid TOML"), "{finding:?}");
        assert!(report.unparseable);
        assert!(!read("ready_sound = true\n").unparseable);
    }

    /// The editor shows the default beside an overridden value.
    #[test]
    fn every_row_carries_its_default_whatever_the_document_sets() {
        let report = read(
            "branch_prefix = \"kh/\"\nautomatic_local_terminals = \"on\"\n[quota.codex]\nhome = \"/h\"\n",
        );
        let pairs = |key| {
            let row = row(&report, key);
            (row.value.as_deref(), row.default.as_deref(), row.source)
        };
        assert_eq!(
            pairs("branch_prefix"),
            (Some("kh/"), Some("feature/"), SettingSource::Document)
        );
        assert_eq!(
            pairs("automatic_local_terminals"),
            (
                Some("on"),
                Some("default_branch_only"),
                SettingSource::Document
            )
        );
        assert_eq!(
            pairs("quota.codex.home"),
            (Some("/h"), None, SettingSource::Document)
        );
        assert_eq!(
            pairs("ready_sound"),
            (Some("false"), Some("false"), SettingSource::Default)
        );
        assert_eq!(read("").rows, {
            let mut rows = read("").rows;
            for row in &mut rows {
                row.default = row.value.clone();
            }
            rows
        });
    }

    #[test]
    fn quota_in_instance_identity_is_a_finding_and_configures_nothing() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_path_buf();
        std::fs::write(
            crate::config::legacy_identity_path(&config),
            "projects = []\n\n[quota]\nenabled = true\n",
        )
        .unwrap();
        let report = load_document(&config, &root.path().join("dashboard.toml"));
        // A [quota] table in the preserved identity file is ignored. Collection stays at the
        // default, which is on unless dashboard.toml sets quota.enabled = false.
        assert_eq!(report.settings.quota, defaults().quota);
        assert!(report.settings.quota.enabled);
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        finding(
            "quota",
            3,
            "quota settings belong in dashboard.toml",
            &report,
        );
    }

    #[test]
    fn unreadable_document_is_a_document_finding() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("inst");
        std::fs::create_dir(&config).unwrap();
        // A directory cannot be read as a file.
        let report = load_document(&config, root.path());
        assert_eq!(report.settings, defaults());
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].key, None);
        // A missing document is the normal first run: no finding.
        let report = load_document(&config, &config.join("dashboard.toml"));
        assert_eq!(report.findings, vec![]);
    }

    #[test]
    fn env_chooses_the_document_path_only() {
        let home = Path::new("/inst");
        assert_eq!(
            document_path_with(home, None),
            PathBuf::from("/inst/dashboard.toml")
        );
        assert_eq!(
            document_path_with(home, Some("/elsewhere/custom.toml".into())),
            PathBuf::from("/elsewhere/custom.toml")
        );
    }

    #[test]
    fn report_round_trips_through_json() {
        let text = FULL.replace("ready_sound = true", "ready_sound = 1\nmystery = 2");
        let report = read(&text);
        assert_eq!(report.findings.len(), 2);
        let json = serde_json::to_string(&report).unwrap();
        assert_eq!(
            serde_json::from_str::<SettingsReport>(&json).unwrap(),
            report
        );
    }
}

#[cfg(test)]
mod operator_tests {
    use super::*;
    #[test]
    fn operator_settings_validate_independently_and_reject_credentials() {
        let report = parse(
            Path::new("/tmp/settings"),
            "[operator]\nmodel='openai/gpt-5.1-codex/mini'\n",
        );
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        assert_eq!(
            report.settings.operator.model.as_deref(),
            Some("openai/gpt-5.1-codex/mini")
        );
        assert!(report.rows.iter().any(|row| row.key == "operator.model"
            && row.source == ovrcr_protocol::SettingSource::Document));
        let report = parse(
            Path::new("/tmp/settings"),
            "[operator]\nmodel=' '\napi_key='forbidden'\n",
        );
        assert_eq!(report.findings.len(), 2);
        assert_eq!(
            report.settings.operator,
            ovrcr_protocol::OperatorSettings::default()
        );
        // A bare model id has no provider; the shared syntax splits once at the first slash.
        let report = parse(
            Path::new("/tmp/settings"),
            "[operator]\nmodel='gpt-5.1-codex'\n",
        );
        assert_eq!(report.findings.len(), 1);
        assert_eq!(
            report.settings.operator,
            ovrcr_protocol::OperatorSettings::default()
        );
        for invalid in ["[]", "3", "true"] {
            let report = parse(Path::new("/tmp/settings"), &format!("operator={invalid}"));
            assert_eq!(report.findings.len(), 1);
            assert_eq!(report.settings.operator, Default::default());
        }
    }
    #[test]
    fn operator_editor_uses_the_same_loader_validation() {
        let root = tempfile::tempdir().unwrap();
        let document = root.path().join("dashboard.toml");
        std::fs::write(&document, "").unwrap();
        set(&document, "operator.model", Some("'openai/model'")).unwrap();
        assert_eq!(
            load_document(root.path(), &document)
                .settings
                .operator
                .model
                .as_deref(),
            Some("openai/model")
        );
        assert!(set(&document, "operator.model", Some("' '")).is_err());
        assert!(set(&document, "operator.api_key", Some("'forbidden'")).is_err());

        set(
            &document,
            "operator.provider_models.anthropic",
            Some("'claude-sonnet-4-5'"),
        )
        .unwrap();
        set(
            &document,
            "operator.provider_models.google",
            Some("'gemini-2.5-pro'"),
        )
        .unwrap();
        let loaded = load_document(root.path(), &document);
        assert!(loaded.findings.is_empty(), "{:?}", loaded.findings);
        assert_eq!(
            loaded
                .settings
                .operator
                .provider_models
                .get("anthropic")
                .map(String::as_str),
            Some("claude-sonnet-4-5")
        );
        assert_eq!(
            loaded
                .settings
                .operator
                .provider_models
                .get("google")
                .map(String::as_str),
            Some("gemini-2.5-pro")
        );
        assert!(
            set(&document, "operator.provider_models.anthropic", Some("' '")).is_err(),
            "whitespace-only model id must be refused"
        );
        set(&document, "operator.provider_models.anthropic", None).unwrap();
        let after_reset = load_document(root.path(), &document);
        assert!(
            !after_reset
                .settings
                .operator
                .provider_models
                .contains_key("anthropic")
        );
        assert_eq!(
            after_reset
                .settings
                .operator
                .provider_models
                .get("google")
                .map(String::as_str),
            Some("gemini-2.5-pro")
        );
    }
}
