//! Compiled Operator worker against a deterministic fake Pi RPC peer.
//!
//! Every test owns a private instance, server, Pi profile and fake process. The
//! fake speaks pi's LF-framed RPC vocabulary and records each command and
//! admission in an append-only receipt, so assertions are about what the worker
//! actually asked Pi to do, not about a simulated Rust interface.

#[path = "support/fake_pi.rs"]
mod fake_pi;
#[path = "support/operator_harness.rs"]
mod harness;
#[path = "support/live.rs"]
mod live;

use fake_pi::{FakePi, Scenario, Step};
use harness::{OperatorClient, Registry};
use live::Live;
use ovrcr::operator::rpc::{FRAME_LIMIT, RpcChild, RpcMessage};
use ovrcr::protocol::{
    OperatorMessageContent, OperatorToolStatus, OperatorTurnState, OperatorWorkerEvent, Request,
    Response,
};
use serde_json::{Value, json};
use std::{os::unix::fs::MetadataExt, path::Path, process::Command, time::Duration};

const SENTINEL: &str = "sk-FIXTURE-CREDENTIAL-SENTINEL-7f3a";

fn worker_fixture(scenario: &Scenario) -> (Live, FakePi, OperatorClient) {
    let live = Live::idle().bounded();
    let fake = FakePi::install(&live.config, live.root.path());
    fake.script(scenario);
    live.start_binary_env(&[fake_pi::executable_env(&fake)]);
    let client = OperatorClient::connect(&live);
    (live, fake, client)
}

fn deltas_for(history: &ovrcr::protocol::OperatorHistory, turn: u64) -> String {
    history
        .messages
        .iter()
        .filter(|message| message.turn.0 == turn)
        .filter_map(|message| match &message.content {
            OperatorMessageContent::Worker(OperatorWorkerEvent::AssistantDelta(text)) => {
                Some(text.clone())
            }
            _ => None,
        })
        .collect()
}

fn thinking_for(history: &ovrcr::protocol::OperatorHistory, turn: u64) -> Vec<String> {
    history
        .messages
        .iter()
        .filter(|message| message.turn.0 == turn)
        .filter_map(|message| match &message.content {
            OperatorMessageContent::Worker(OperatorWorkerEvent::ThinkingDelta(text)) => {
                Some(text.clone())
            }
            _ => None,
        })
        .collect()
}

fn selected_models_in_transcript(history: &ovrcr::protocol::OperatorHistory) -> usize {
    history
        .messages
        .iter()
        .filter(|message| {
            matches!(
                message.content,
                OperatorMessageContent::Worker(OperatorWorkerEvent::ModelSelected { .. })
            )
        })
        .count()
}

fn failed_text(history: &ovrcr::protocol::OperatorHistory) -> Option<String> {
    history
        .messages
        .iter()
        .find_map(|message| match &message.content {
            OperatorMessageContent::Worker(OperatorWorkerEvent::Failed(text)) => Some(text.clone()),
            _ => None,
        })
}

#[test]
fn reasoning_setting_is_applied_read_back_and_kept_after_model_change() {
    use ovrcr::protocol::OperatorThinkingLevel as Level;
    let mut scenario = Scenario::new();
    scenario.set(
        "available_thinking_levels",
        json!(["minimal", "low", "medium", "high"]),
    );
    scenario.steps(vec![Step::assistant("reasoning applied"), Step::Settle]);
    let (_live, fake, mut client) = worker_fixture(&scenario);
    assert_eq!(
        client.exchange(Request::SetSetting {
            path: "operator.thinking_level".into(),
            value: Some("'xhigh'".into()),
        }),
        Response::Ok
    );
    let opened = client.open();
    client.submit_turn(&opened, "first");
    let history = client.wait_terminal(opened.id);
    let reasoning = history.conversation.reasoning.as_ref().unwrap();
    assert_eq!(reasoning.requested, Level::Xhigh);
    assert_eq!(reasoning.level, Level::High, "Pi silently substitutes high");
    assert_eq!(
        reasoning.available,
        vec![Level::Minimal, Level::Low, Level::Medium, Level::High]
    );
    assert!(history.messages.iter().all(|message| !matches!(
        message.content,
        OperatorMessageContent::Worker(OperatorWorkerEvent::ReasoningSelected(_))
    )));
    client.wait_stopped(opened.id);

    assert_eq!(
        client.exchange(Request::SetSetting {
            path: "operator.model".into(),
            value: Some("'fixture/alternate'".into()),
        }),
        Response::Ok
    );
    fake.clear_log();
    let summary = client.current().unwrap();
    client.submit_turn(&summary, "second");
    let history = client.wait_terminal(opened.id);
    assert_eq!(history.conversation.model.as_ref().unwrap().id, "alternate");
    assert_eq!(
        history.conversation.reasoning.as_ref().unwrap().requested,
        Level::Xhigh
    );
    let log = fake.log();
    let set = log
        .iter()
        .position(|line| line["command"] == "set_thinking_level")
        .unwrap();
    assert_eq!(log[set]["level"], "xhigh");
    assert!(log[..set].iter().any(|line| line["command"] == "set_model"));
    assert!(
        log[set + 1..]
            .iter()
            .any(|line| line["command"] == "get_state")
    );
    client.wait_stopped(opened.id);
    assert_eq!(
        client.exchange(Request::SetSetting {
            path: "operator.model".into(),
            value: Some("'fixture/default'".into()),
        }),
        Response::Ok
    );
    scenario.set("available_thinking_levels", json!(["bogus"]));
    fake.script(&scenario);
    let summary = client.current().unwrap();
    client.submit_turn(&summary, "invalid capabilities after model change");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert_eq!(history.conversation.model.as_ref().unwrap().id, "default");
    assert!(
        history.conversation.reasoning.is_none(),
        "the new model must not retain old capabilities"
    );
}

#[test]
fn invalid_pi_reasoning_readback_stops_before_prompt() {
    for available in [json!([]), json!(["bogus"]), json!(["medium", "medium"])] {
        let mut scenario = Scenario::new();
        scenario.set("available_thinking_levels", available);
        let (_live, fake, mut client) = worker_fixture(&scenario);
        let opened = client.open();
        client.submit_turn(&opened, "must not run");
        let history = client.wait_terminal(opened.id);
        assert_eq!(
            history.conversation.current_turn.as_ref().unwrap().state,
            OperatorTurnState::Error
        );
        assert!(fake.log().iter().all(|line| line["event"] != "prompt"));
    }
}

#[test]
fn operator_cli_exposes_setup_and_models_and_hides_worker() {
    let live = Live::idle();
    let output = live
        .command()
        .args(["operator", "--help"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "operator CLI missing: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let help = String::from_utf8_lossy(&output.stdout);
    for command in ["setup", "auth", "models"] {
        assert!(help.contains(command), "missing {command}: {help}");
    }
    assert!(!help.contains("worker"), "worker must stay hidden: {help}");
    assert!(help.contains("/skill:<name> [request]"));
    assert!(help.contains("/skill:ovrcr-status"));
    for removed in ["login", "logout", "status"] {
        assert!(
            !help
                .lines()
                .any(|line| line.split_whitespace().next() == Some(removed)),
            "obsolete auth command {removed} remains: {help}"
        );
    }
}

#[test]
fn setup_requires_a_terminal_and_refuses_json_before_starting_pi() {
    let live = Live::idle();
    let json = live
        .command()
        .args(["--json", "operator", "setup"])
        .output()
        .unwrap();
    assert!(!json.status.success());
    assert!(
        String::from_utf8_lossy(&json.stderr).contains("drop --json"),
        "{}",
        String::from_utf8_lossy(&json.stderr)
    );
    let plain = live.command().args(["operator", "setup"]).output().unwrap();
    assert!(!plain.status.success());
    assert!(
        String::from_utf8_lossy(&plain.stderr).contains("interactive terminal"),
        "{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    assert!(
        !live.config.join("operator-pi").exists(),
        "refused setup must not prepare a profile or launch pi"
    );
}

#[test]
fn models_lists_the_dedicated_profiles_catalog_without_launching_a_server() {
    let live = Live::idle();
    let fake = FakePi::install(&live.config, live.root.path());
    let mut scenario = Scenario::new();
    scenario.models(vec![
        ("fixture", "default", "Fixture Default"),
        ("fixture", "default", "Duplicate Name"),
        ("vendor", "model/slash", "Vendor Model"),
    ]);
    fake.script(&scenario);

    let text = live
        .command()
        .args(["operator", "models"])
        .env("OVRCR_PI_EXECUTABLE", &fake.wrapper)
        .output()
        .unwrap();
    assert!(
        text.status.success(),
        "{}",
        String::from_utf8_lossy(&text.stderr)
    );
    let expected = "fixture/default\tFixture Default\nvendor/model/slash\tVendor Model\n";
    assert_eq!(String::from_utf8_lossy(&text.stdout), expected);
    assert!(
        !live.socket.exists(),
        "model listing must not start a Server"
    );

    let json_output = live
        .command()
        .args(["--json", "operator", "models"])
        .env("OVRCR_PI_EXECUTABLE", &fake.wrapper)
        .output()
        .unwrap();
    assert!(json_output.status.success());
    let decoded: Value = serde_json::from_slice(&json_output.stdout).unwrap();
    assert_eq!(
        decoded,
        json!({"models": [
            {"provider": "fixture", "id": "default", "name": "Fixture Default"},
            {"provider": "vendor", "id": "model/slash", "name": "Vendor Model"}
        ]})
    );
    let log = fake.log();
    let catalog_commands = log
        .iter()
        .filter(|line| line["event"] == "command" && line["command"] == "get_available_models")
        .count();
    assert_nonzero(catalog_commands, "model catalog commands");
    assert!(
        log.iter().filter(|line| line["event"] == "start").count() >= 2,
        "each listing launches its own Pi catalog process: {log:#?}"
    );

    // Trailing `operator models --json` uses the dedicated `operator-pi` profile,
    // ignores any ambient `HOME/.pi` scenario, and redacts native stderr on failure.
    let ambient_home = live.root.path().join("ambient-home");
    let mut ambient_scenario = Scenario::new();
    ambient_scenario.models(vec![("ambient", "wrong", "Ambient Wrong")]);
    ambient_scenario.install_at(&ambient_home.join(".pi").join("fake-pi-scenario.json"));

    let trailing_json = live
        .command()
        .args(["operator", "models", "--json"])
        .env("HOME", &ambient_home)
        .env("OVRCR_PI_EXECUTABLE", &fake.wrapper)
        .output()
        .unwrap();
    assert!(
        trailing_json.status.success(),
        "{}",
        String::from_utf8_lossy(&trailing_json.stderr)
    );
    let trailing_decoded: Value = serde_json::from_slice(&trailing_json.stdout).unwrap();
    assert_eq!(trailing_decoded, decoded);

    let mut failing = Scenario::new();
    failing.startup("exit");
    failing.startup_stderr("sk-secret-native-stderr-token\n");
    fake.script(&failing);
    let failed_json = live
        .command()
        .args(["operator", "models", "--json"])
        .env("OVRCR_PI_EXECUTABLE", &fake.wrapper)
        .output()
        .unwrap();
    assert!(!failed_json.status.success());
    let stdout = String::from_utf8_lossy(&failed_json.stdout);
    let stderr = String::from_utf8_lossy(&failed_json.stderr);
    assert!(
        !stdout.contains("sk-secret-native-stderr-token")
            && !stderr.contains("sk-secret-native-stderr-token"),
        "native stderr must stay redacted: stdout={stdout:?} stderr={stderr:?}"
    );
}

fn assert_nonzero(count: usize, what: &str) {
    assert!(count > 0, "{what} must be nonzero");
}

// ------------------------------------------------------------ RPC framing

/// Spawn the fake with a standalone scenario and no instance profile.
fn direct_child(scenario: &Scenario, dir: &Path) -> RpcChild {
    let fake = FakePi::install(dir, dir);
    let scenario_path = dir.join("standalone-scenario.json");
    fake.standalone_script(scenario, &scenario_path);
    let mut command = Command::new(&fake.wrapper);
    command
        .args(["--mode", "rpc", "--session-dir"])
        .arg(dir)
        .arg("--session-id")
        .arg("fixture")
        .env("FAKE_PI_SCENARIO", &scenario_path);
    RpcChild::spawn(&mut command, true).unwrap()
}

#[test]
fn rpc_splits_on_lf_only_and_separators_stay_inside_strings() {
    let dir = tempfile::tempdir().unwrap();
    let mut scenario = Scenario::new();
    scenario.contract("none");
    scenario.startup_records(vec![
        "{\"type\":\"note\",\"text\":\"a\u{2028}b\u{2029}c\"}\n".into(),
        "{\"type\":\"message_update\",\"assistantMessageEvent\":{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"x\"}}\r\n"
            .into(),
    ]);
    let mut child = direct_child(&scenario, dir.path());
    let first = match child.next_message(Some(Duration::from_secs(10))).unwrap() {
        RpcMessage::Event(event) => event,
        other => panic!("expected event: {other:?}"),
    };
    assert_eq!(first["text"], "a\u{2028}b\u{2029}c");
    let second = match child.next_message(Some(Duration::from_secs(10))).unwrap() {
        RpcMessage::Event(event) => event,
        other => panic!("expected event: {other:?}"),
    };
    assert_eq!(second["assistantMessageEvent"]["delta"], "x");
    child.terminate(Duration::from_millis(200));
}

#[test]
fn rpc_accepts_an_exact_limit_record_and_refuses_one_byte_more() {
    let prefix = "{\"type\":\"note\",\"pad\":\"";
    let padding = FRAME_LIMIT - prefix.len() - 2;
    let dir = tempfile::tempdir().unwrap();
    let mut exact = Scenario::new();
    exact.contract("none");
    exact.startup_records(vec![format!("{prefix}{}\"}}\n", "a".repeat(padding))]);
    let mut child = direct_child(&exact, dir.path());
    let message = child.next_message(Some(Duration::from_secs(60))).unwrap();
    match message {
        RpcMessage::Event(event) => assert_eq!(event["type"], "note"),
        other => panic!("expected exact-limit record: {other:?}"),
    }
    child.terminate(Duration::from_millis(200));

    let dir = tempfile::tempdir().unwrap();
    let mut over = Scenario::new();
    over.contract("none");
    over.startup_records(vec![format!("{prefix}{}\"}}\n", "a".repeat(padding + 1))]);
    let mut child = direct_child(&over, dir.path());
    let error = child
        .next_message(Some(Duration::from_secs(60)))
        .expect_err("16 MiB + 1 complete record must be refused");
    assert_eq!(error.kind(), ovrcr::operator::pi::PiErrorKind::Request);
    child.terminate(Duration::from_millis(200));
}

#[test]
fn rpc_refuses_an_incomplete_record_past_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut scenario = Scenario::new();
    scenario.contract("none");
    scenario.startup_records(vec!["a".repeat(FRAME_LIMIT + 1)]);
    let mut child = direct_child(&scenario, dir.path());
    let error = child
        .next_message(Some(Duration::from_secs(60)))
        .expect_err("an unterminated >16 MiB record must be refused");
    assert_eq!(error.kind(), ovrcr::operator::pi::PiErrorKind::Request);
    child.terminate(Duration::from_millis(200));
}

#[test]
fn rpc_refuses_an_oversize_command_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let mut scenario = Scenario::new();
    scenario.contract("none");
    let mut child = direct_child(&scenario, dir.path());
    let error = child
        .send(&json!({"type": "prompt", "pad": "a".repeat(FRAME_LIMIT)}))
        .expect_err("commands above the frame limit must not be written");
    assert_eq!(error.kind(), ovrcr::operator::pi::PiErrorKind::Request);
    child.terminate(Duration::from_millis(200));
}

// ------------------------------------------------------------ worker turns

#[test]
fn a_completed_turn_selects_the_profile_default_and_promotes_its_checkpoint() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![Step::assistant("first answer"), Step::Settle]);
    let (live, fake, mut client) = worker_fixture(&scenario);

    let opened = client.open();
    assert!(
        opened.model.is_none(),
        "no model before the first selection"
    );
    assert_eq!(opened.title, "Operator");
    let turned = client.submit_turn(&opened, "do the fixture task");
    let history = client.wait_terminal(opened.id);
    let turn = history.conversation.current_turn.as_ref().unwrap();
    assert_eq!(
        turn.state,
        OperatorTurnState::Complete,
        "history: {history:#?}\nfake pi: {:#?}",
        fake.log()
    );

    assert!(deltas_for(&history, turned.identity.turn.0).contains("first answer"));
    assert_eq!(
        selected_models_in_transcript(&history),
        0,
        "the model selection is retained metadata, not a visible journal entry"
    );
    assert_eq!(
        history
            .conversation
            .model
            .as_ref()
            .map(|m| format!("{}/{}", m.provider, m.id)),
        Some("fixture/default".to_string())
    );

    let registry = Registry::of(&live);
    assert_eq!(
        registry.checkpoint(opened.id.0),
        Some(turned.identity.turn.0 as i64)
    );
    assert_eq!(
        registry.turn_state(turned.identity.turn.0),
        Some("Complete".into())
    );
    let digests = registry.batch_digests(turned.identity.turn.0);
    assert_nonzero(digests.len(), "committed batch receipts");

    // Receipts prove what the worker asked: exact ids, exact model, one prompt.
    let log = fake.log();
    let commands: Vec<&Value> = log
        .iter()
        .filter(|line| line["event"] == "command")
        .collect();
    assert_nonzero(commands.len(), "RPC commands");
    assert!(
        commands.iter().all(|line| line["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("ovcr-") || id.starts_with("ovrcr-"))),
        "every command carries a request id: {commands:#?}"
    );
    let set_model = log
        .iter()
        .find(|line| line["event"] == "command" && line["command"] == "set_model")
        .expect("set_model receipt");
    assert_eq!(set_model["provider"], "fixture");
    assert_eq!(set_model["modelId"], "default");
    assert_eq!(set_model["found"], true);
    let prompts: Vec<&Value> = log
        .iter()
        .filter(|line| line["event"] == "prompt")
        .collect();
    assert_eq!(prompts.len(), 1, "exactly one prompt per turn");
    let prompt = prompts[0]["message"].as_str().unwrap();
    assert!(prompt.starts_with("Captured OVRCR context"));
    assert!(prompt.contains("do the fixture task"));
    assert!(log.iter().any(|line| line["event"] == "stdin_closed"));

    // The promoted native session file is private, correctly identified and synced.
    let attempt = live
        .config
        .join("operator-pi/turns")
        .join(turned.identity.turn.0.to_string());
    let session = attempt.join("session.jsonl");
    let metadata = std::fs::symlink_metadata(&session).unwrap();
    assert!(metadata.is_file());
    assert_eq!(metadata.mode() & 0o777, 0o600);
    let header: Value = serde_json::from_str(
        std::fs::read_to_string(&session)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(header["type"], "session");
    assert_eq!(header["id"], format!("operator-{}", opened.id.0));
    assert_eq!(
        header["cwd"].as_str().unwrap(),
        live.config
            .join("operator-workdir")
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
    );

    client.wait_stopped(opened.id);
    assert!(
        !client.session(opened.session).phase.is_live(),
        "controlled stop must retire the worker process"
    );
}

#[test]
fn an_interrupted_turn_keeps_its_partial_journal_and_never_promotes_a_checkpoint() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::Delta("partial answer".into()),
        Step::Hold,
    ]);
    let (live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "start something long");
    let partial = client.wait_history(opened.id, |history| {
        harness::has_assistant(history, "partial answer")
    });
    assert_eq!(
        partial.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Running
    );
    assert!(
        !partial.conversation.worker_stopped,
        "a Running turn is never stop proof"
    );
    let pgid = harness::own_worker_group(&live, &mut client, opened.session);

    let stopped = client.stop_turn(turned.identity);
    assert_eq!(stopped.state, OperatorTurnState::Interrupted);
    let history = client.wait_stopped(opened.id);
    assert!(harness::has_assistant(&history, "partial answer"));
    assert!(harness::interrupted(&history));
    harness::assert_group_absent(&live, pgid);

    assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
    let attempt = live
        .config
        .join("operator-pi/turns")
        .join(turned.identity.turn.0.to_string());
    assert!(
        attempt.is_dir(),
        "uncertain attempt evidence must be preserved"
    );
    assert!(
        !attempt.join("session.jsonl").exists(),
        "an interrupted attempt's session must not become a checkpoint"
    );
}

#[test]
fn a_native_failure_commits_one_fixed_message_without_a_checkpoint() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![Step::Event(
        json!({"type": "extension_error", "message": SENTINEL}),
    )]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "fail");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert_eq!(
        failed_text(&history).as_deref(),
        Some("Pi request failed; inspect the partial journal before retrying.")
    );
    assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
    assert!(deltas_for(&history, turned.identity.turn.0).is_empty());
    assert!(
        !harness::history_text(&history).contains("sk-"),
        "native/provider bodies never enter the journal"
    );
    client.wait_stopped(opened.id);
    let _ = fake;
}

#[test]
fn a_startup_failure_refuses_the_turn_before_any_prompt() {
    let mut scenario = Scenario::new();
    scenario.startup("exit");
    scenario.startup_stderr(SENTINEL);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "never prompted");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert_eq!(
        failed_text(&history).as_deref(),
        Some("Pi request failed; inspect the partial journal before retrying.")
    );
    assert!(
        fake.log().iter().all(|line| line["event"] != "prompt"),
        "no prompt may follow a failed start"
    );
    assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
    assert!(!harness::history_text(&history).contains(SENTINEL));
    assert!(!client.serialized_messages().contains(SENTINEL));
    assert!(!harness::settings_text(&live).contains(SENTINEL));
    let _ = turned;
}

#[test]
fn a_wrong_extension_contract_refuses_the_turn_before_any_prompt() {
    for mode in ["wrong_session", "wrong_tools", "invalid"] {
        let mut scenario = Scenario::new();
        scenario.contract(mode);
        scenario.steps(vec![Step::assistant("must not run")]);
        let (live, fake, mut client) = worker_fixture(&scenario);
        let opened = client.open();
        client.submit_turn(&opened, "contract");
        let history = client.wait_terminal(opened.id);
        assert_eq!(
            history.conversation.current_turn.as_ref().unwrap().state,
            OperatorTurnState::Error,
            "contract mode {mode}"
        );
        assert_eq!(
            failed_text(&history).as_deref(),
            Some("Pi Operator integration is unavailable; no prompt was sent."),
            "contract mode {mode}"
        );
        assert!(
            fake.log().iter().all(|line| line["event"] != "prompt"),
            "no prompt may follow a refused contract ({mode})"
        );
        assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
    }
}

#[test]
fn a_resumed_turn_uses_the_fresh_profile_default_and_the_last_completed_checkpoint() {
    let mut first = Scenario::new();
    first.steps(vec![Step::assistant("turn one answer"), Step::Settle]);
    let (live, fake, mut client) = worker_fixture(&first);
    let opened = client.open();
    let turn_one = client.submit_turn(&opened, "first");
    client.wait_history(opened.id, |history| {
        history.conversation.current_turn.as_ref().unwrap().state == OperatorTurnState::Complete
    });
    client.wait_stopped(opened.id);
    let checkpoint = live
        .config
        .join("operator-pi/turns")
        .join(turn_one.identity.turn.0.to_string())
        .join("session.jsonl");
    let checkpoint_bytes = std::fs::read_to_string(&checkpoint).unwrap();
    assert!(checkpoint_bytes.contains("turn one answer"));

    // Pi re-derives its thinking choice after a model change. Default must
    // leave that choice alone instead of restoring the startup level.
    let mut second = Scenario::new();
    second.default_model("fixture", "alternate");
    second.set("thinking_level", json!("high"));
    second.steps(vec![Step::assistant("turn two answer"), Step::Settle]);
    fake.script(&second);
    fake.clear_log();

    let summary = client.current().unwrap();
    assert_eq!(
        summary.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    let turn_two = client.submit_turn(&summary, "second");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    assert_eq!(
        history.conversation.model.as_ref().map(|m| m.id.clone()),
        Some("alternate".into())
    );

    let log = fake.log();
    let switch = log
        .iter()
        .find(|line| line["event"] == "switch")
        .expect("checkpoint switch receipt");
    assert_eq!(switch["exists"], true);
    let switch_path = Path::new(switch["path"].as_str().unwrap());
    assert_eq!(
        switch_path.parent().unwrap(),
        live.config
            .join("operator-pi/runs")
            .join(turn_two.identity.run.0.to_string())
            .as_path()
    );
    let copied = std::fs::read_to_string(switch_path).unwrap();
    assert!(
        copied.contains("turn one answer"),
        "the resumed session must contain prior successful context: {copied}"
    );
    let set_model = log
        .iter()
        .find(|line| line["event"] == "command" && line["command"] == "set_model")
        .unwrap();
    assert_eq!(set_model["modelId"], "alternate");
    assert!(
        log.iter()
            .all(|line| line["command"] != "set_thinking_level"),
        "default must leave Pi's model-specific thinking choice alone"
    );
    assert_eq!(
        history.conversation.reasoning.as_ref().unwrap().level,
        ovrcr::protocol::OperatorThinkingLevel::High
    );

    // Only the new checkpoint survives; the superseded copy is removed.
    assert!(
        !checkpoint.exists(),
        "the superseded checkpoint copy must be removed after acknowledgement"
    );
    assert_eq!(
        Registry::of(&live).checkpoint(opened.id.0),
        Some(turn_two.identity.turn.0 as i64)
    );
}

#[test]
fn submit_snapshots_the_model_override_for_that_turn_only() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![Step::assistant("ok"), Step::Settle]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();

    assert_eq!(
        client.exchange(Request::SetSetting {
            path: "operator.model".into(),
            value: Some("\"fixture/alternate\"".into())
        }),
        Response::Ok
    );
    let turned = client.submit_turn(&opened, "use the snapshot");
    // A settings edit after acceptance cannot change this turn.
    assert_eq!(
        client.exchange(Request::SetSetting {
            path: "operator.model".into(),
            value: Some("\"fixture/default\"".into())
        }),
        Response::Ok
    );
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.model.as_ref().map(|m| m.id.clone()),
        Some("alternate".into())
    );
    let registry = Registry::of(&live);
    assert_eq!(
        registry.model_override(turned.identity.turn.0).as_deref(),
        Some("fixture/alternate")
    );
    let log = fake.log();
    let set_model = log
        .iter()
        .find(|line| line["event"] == "command" && line["command"] == "set_model")
        .unwrap();
    assert_eq!(set_model["modelId"], "alternate");

    // The next accepted turn reads the edited settings instead.
    // A follow-up requires the previous turn's controlled-stop proof.
    client.wait_stopped(opened.id);
    let summary = client.current().unwrap();
    let second = client.submit_turn(&summary, "next turn");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.model.as_ref().map(|m| m.id.clone()),
        Some("default".into())
    );
    assert_eq!(
        Registry::of(&live)
            .model_override(second.identity.turn.0)
            .as_deref(),
        Some("fixture/default")
    );
}

#[test]
fn assistant_text_is_prefix_deduplicated_and_a_contradiction_fails() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Partial {
            streamed: "Hello ".into(),
            text: "Hello world".into(),
            stop: "stop".into(),
        },
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "deduplicate");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "Hello world");

    let mut contradiction = Scenario::new();
    contradiction.steps(vec![
        Step::Contradiction {
            streamed: "Hello".into(),
            text: "Goodbye".into(),
        },
        Step::Settle,
    ]);
    let (live, _fake, mut client) = worker_fixture(&contradiction);
    let opened = client.open();
    client.submit_turn(&opened, "contradict");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert_eq!(
        failed_text(&history).as_deref(),
        Some("Pi request failed; inspect the partial journal before retrying.")
    );
    assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
}

#[test]
fn thinking_deltas_stream_before_a_held_answer_and_final_blocks_do_not_duplicate() {
    let release_dir = tempfile::tempdir().unwrap();
    let release = release_dir.path().join("release");
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::thinking_delta(0, "First thought. "),
        Step::thinking_delta(0, "Second thought."),
        Step::WaitFile(release.clone()),
        Step::TextDelta {
            index: 1,
            text: "Answer.".into(),
        },
        Step::ThinkingMessageEnd {
            thinking: "First thought. Second thought.".into(),
            text: "Answer.".into(),
            stop: "stop".into(),
        },
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "think first");

    let partial = client.wait_history(opened.id, |history| {
        thinking_for(history, turned.identity.turn.0).join("") == "First thought. Second thought."
    });
    assert_eq!(
        partial.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Running
    );
    assert_eq!(
        deltas_for(&partial, turned.identity.turn.0),
        "",
        "the answer is still held"
    );

    std::fs::write(&release, "go").unwrap();
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0).join(""),
        "First thought. Second thought.",
        "the final thinking block must not repeat or extend the streamed prefix"
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "Answer.");
    let thinking = history
        .messages
        .iter()
        .position(|message| {
            message.turn == turned.identity.turn
                && matches!(
                    message.content,
                    OperatorMessageContent::Worker(OperatorWorkerEvent::ThinkingDelta(_))
                )
        })
        .expect("thinking is visible");
    let answer = history
        .messages
        .iter()
        .position(|message| {
            message.turn == turned.identity.turn
                && matches!(
                    message.content,
                    OperatorMessageContent::Worker(OperatorWorkerEvent::AssistantDelta(_))
                )
        })
        .expect("answer is visible");
    assert!(thinking < answer, "thinking precedes the answer");
}

#[test]
fn thinking_end_reconciles_responses_separator_normalization() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::thinking_delta(0, "part one"),
        Step::thinking_delta(0, "\n\n"),
        Step::thinking_delta(0, "part two"),
        Step::thinking_delta(0, "\n\n"),
        Step::ThinkingEnd {
            index: 0,
            content: "part one\n\npart two".into(),
        },
        Step::TextDelta {
            index: 1,
            text: "answer".into(),
        },
        Step::ThinkingMessageEnd {
            thinking: "part one\n\npart two".into(),
            text: "answer".into(),
            stop: "stop".into(),
        },
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "responses reasoning");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{history:#?}"
    );
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0).join(""),
        "part one\n\npart two",
        "the synthetic trailing separator is retracted, not streamed or duplicated"
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "answer");
}

#[test]
fn interleaved_text_and_thinking_indexes_keep_arrival_order_and_prefixes() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::thinking_delta(0, "think "),
        Step::TextDelta {
            index: 1,
            text: "answer ".into(),
        },
        Step::thinking_delta(0, "more"),
        Step::TextDelta {
            index: 1,
            text: "done".into(),
        },
        Step::ThinkingMessageEnd {
            thinking: "think more".into(),
            text: "answer done".into(),
            stop: "stop".into(),
        },
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "interleaved blocks");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{history:#?}"
    );
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0).join(""),
        "think more"
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "answer done");
    let order: Vec<&str> = history
        .messages
        .iter()
        .filter(|message| message.turn == turned.identity.turn)
        .filter_map(|message| match &message.content {
            OperatorMessageContent::Worker(OperatorWorkerEvent::ThinkingDelta(_)) => {
                Some("thinking")
            }
            OperatorMessageContent::Worker(OperatorWorkerEvent::AssistantDelta(_)) => {
                Some("answer")
            }
            _ => None,
        })
        .collect();
    assert_eq!(order, ["thinking", "answer", "thinking", "answer"]);
}

#[test]
fn held_thinking_whitespace_releases_before_the_answer() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::thinking_delta(0, "plan "),
        Step::TextDelta {
            index: 1,
            text: "answer".into(),
        },
        Step::ThinkingEnd {
            index: 0,
            content: "plan ".into(),
        },
        Step::ThinkingMessageEnd {
            thinking: "plan ".into(),
            text: "answer".into(),
            stop: "stop".into(),
        },
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "held separator");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{history:#?}"
    );
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0).join(""),
        "plan ",
        "whitespace streamed before the answer stays in arrival order"
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "answer");
    let order: Vec<&str> = history
        .messages
        .iter()
        .filter(|message| message.turn == turned.identity.turn)
        .filter_map(|message| match &message.content {
            OperatorMessageContent::Worker(OperatorWorkerEvent::ThinkingDelta(_)) => {
                Some("thinking")
            }
            OperatorMessageContent::Worker(OperatorWorkerEvent::AssistantDelta(_)) => {
                Some("answer")
            }
            _ => None,
        })
        .collect();
    assert_eq!(order, ["thinking", "answer"]);
}

#[test]
fn end_only_thinking_before_answer_stays_in_order() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::ThinkingEnd {
            index: 0,
            content: "plan".into(),
        },
        Step::TextDelta {
            index: 1,
            text: "answer".into(),
        },
        Step::Event(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": "plan"},
                    {"type": "text", "text": "answer"}
                ],
                "stopReason": "stop"
            }
        })),
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "end-only thinking");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{history:#?}"
    );
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0),
        vec!["plan".to_string()]
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "answer");
    let order: Vec<&str> = history
        .messages
        .iter()
        .filter(|message| message.turn == turned.identity.turn)
        .filter_map(|message| match &message.content {
            OperatorMessageContent::Worker(OperatorWorkerEvent::ThinkingDelta(_)) => {
                Some("thinking")
            }
            OperatorMessageContent::Worker(OperatorWorkerEvent::AssistantDelta(_)) => {
                Some("answer")
            }
            _ => None,
        })
        .collect();
    assert_eq!(order, ["thinking", "answer"]);
}

#[test]
fn end_only_redacted_thinking_never_becomes_a_block() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::ThinkingEnd {
            index: 0,
            content: "[Reasoning redacted]".into(),
        },
        Step::TextDelta {
            index: 1,
            text: "answer".into(),
        },
        Step::Event(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [
                    {
                        "type": "thinking",
                        "thinking": "[Reasoning redacted]",
                        "redacted": true
                    },
                    {"type": "text", "text": "answer"}
                ],
                "stopReason": "stop"
            }
        })),
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "redacted thinking");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{history:#?}"
    );
    assert!(thinking_for(&history, turned.identity.turn.0).is_empty());
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "answer");
    assert!(!harness::history_text(&history).contains("Reasoning redacted"));
}

#[test]
fn deferred_end_only_block_preserves_interleaved_arrival_runs() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::ThinkingEnd {
            index: 0,
            content: "plan".into(),
        },
        Step::TextDelta {
            index: 1,
            text: "A".into(),
        },
        Step::ThinkingStart { index: 2 },
        Step::thinking_delta(2, "B"),
        Step::TextDelta {
            index: 1,
            text: "C".into(),
        },
        Step::Event(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": "plan"},
                    {"type": "text", "text": "AC"},
                    {"type": "thinking", "thinking": "B"}
                ],
                "stopReason": "stop"
            }
        })),
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "deferred interleave");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{history:#?}"
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "AC");
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0).join(""),
        "planB"
    );
    let order: Vec<&str> = history
        .messages
        .iter()
        .filter(|message| message.turn == turned.identity.turn)
        .filter_map(|message| match &message.content {
            OperatorMessageContent::Worker(OperatorWorkerEvent::ThinkingDelta(_)) => {
                Some("thinking")
            }
            OperatorMessageContent::Worker(OperatorWorkerEvent::AssistantDelta(_)) => {
                Some("answer")
            }
            _ => None,
        })
        .collect();
    assert_eq!(order, ["thinking", "answer", "thinking", "answer"]);
}

#[test]
fn deferred_buffered_thinking_end_retracts_its_trailing_separator() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::ThinkingEnd {
            index: 0,
            content: "plan".into(),
        },
        Step::ThinkingStart { index: 1 },
        Step::thinking_delta(1, "step"),
        Step::thinking_delta(1, "\n\n"),
        Step::ThinkingEnd {
            index: 1,
            content: "step".into(),
        },
        Step::Event(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": "plan"},
                    {"type": "thinking", "thinking": "step"}
                ],
                "stopReason": "stop"
            }
        })),
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "buffered separator");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{history:#?}"
    );
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0).join(""),
        "planstep",
        "the buffered synthetic separator is retracted without losing input order"
    );
}

#[test]
fn final_content_block_suffixes_append_in_order_without_duplicate_thinking() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::thinking_delta(0, "plan"),
        Step::ThinkingMessageEnd {
            thinking: "plan complete".into(),
            text: "answer".into(),
            stop: "stop".into(),
        },
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "finish the thought");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0),
        vec!["plan complete".to_string()],
        "the unstreamed suffix is appended once"
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "answer");
}

#[test]
fn final_only_thinking_block_is_emitted_once() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::Event(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": "final-only thought"},
                    {"type": "text", "text": "answer"}
                ],
                "stopReason": "stop"
            }
        })),
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "final-only thinking");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0),
        vec!["final-only thought".to_string()]
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "answer");
}

#[test]
fn thinking_and_answer_order_is_preserved_around_a_tool_receipt() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::thinking_delta(0, "plan the call"),
        Step::ThinkingMessageEnd {
            thinking: "plan the call".into(),
            text: String::new(),
            stop: "toolUse".into(),
        },
        Step::Tool {
            id: "call-order".into(),
            name: "bash".into(),
            input: json!({"command": "true"}),
            output: "ok".into(),
            status: "succeeded",
            truncated: false,
            marker: None,
        },
        Step::assistant("done"),
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "call a tool");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    let order: Vec<&str> = history
        .messages
        .iter()
        .filter(|message| message.turn == turned.identity.turn)
        .filter_map(|message| match &message.content {
            OperatorMessageContent::Worker(OperatorWorkerEvent::ThinkingDelta(_)) => {
                Some("thinking")
            }
            OperatorMessageContent::Worker(OperatorWorkerEvent::ToolCall { .. }) => Some("call"),
            OperatorMessageContent::Worker(OperatorWorkerEvent::ToolOutput { .. }) => {
                Some("output")
            }
            OperatorMessageContent::Worker(OperatorWorkerEvent::AssistantDelta(_)) => {
                Some("answer")
            }
            _ => None,
        })
        .collect();
    assert_eq!(order, ["thinking", "call", "output", "answer"]);
}

#[test]
fn thinking_prefix_and_content_block_contradictions_fail_closed() {
    let contradictory = [
        (
            "mid-prefix",
            vec![
                Step::Start,
                Step::ThinkingStart { index: 0 },
                Step::thinking_delta(0, "abc"),
                Step::ThinkingMessageEnd {
                    thinking: "xyz".into(),
                    text: String::new(),
                    stop: "stop".into(),
                },
            ],
        ),
        (
            "suffix after a later block",
            vec![
                Step::Start,
                Step::ThinkingStart { index: 0 },
                Step::thinking_delta(0, "a"),
                Step::TextDelta {
                    index: 1,
                    text: "b".into(),
                },
                Step::Event(json!({
                    "type": "message_end",
                    "message": {
                        "role": "assistant",
                        "content": [
                            {"type": "thinking", "thinking": "ax"},
                            {"type": "text", "text": "b"}
                        ],
                        "stopReason": "stop"
                    }
                })),
            ],
        ),
        (
            "missing content index",
            vec![
                Step::Start,
                Step::Event(json!({
                    "type": "message_update",
                    "assistantMessageEvent": {
                        "type": "thinking_delta", "delta": "no index"
                    }
                })),
            ],
        ),
        (
            "kind conflict",
            vec![
                Step::Start,
                Step::TextDelta {
                    index: 0,
                    text: "answer".into(),
                },
                Step::thinking_delta(0, "thinking"),
            ],
        ),
    ];
    for (case, steps) in contradictory {
        let mut scenario = Scenario::new();
        scenario.steps(steps);
        let (live, _fake, mut client) = worker_fixture(&scenario);
        let opened = client.open();
        client.submit_turn(&opened, "contradict");
        let history = client.wait_terminal(opened.id);
        assert_eq!(
            history.conversation.current_turn.as_ref().unwrap().state,
            OperatorTurnState::Error,
            "{case}: {history:#?}"
        );
        assert_eq!(
            failed_text(&history).as_deref(),
            Some("Pi request failed; inspect the partial journal before retrying."),
            "{case}"
        );
        assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None, "{case}");
        client.wait_stopped(opened.id);
    }
}

#[test]
fn empty_signature_and_redacted_thinking_never_become_a_block() {
    for content in [
        json!([
            {"type": "thinking", "thinking": "", "thinkingSignature": "SIGNATURE-SENTINEL"},
            {"type": "text", "text": "answer"}
        ]),
        json!([
            {
                "type": "thinking",
                "thinking": "REDACTED-SENTINEL",
                "thinkingSignature": "ENCRYPTED-SENTINEL",
                "redacted": true
            },
            {"type": "text", "text": "answer"}
        ]),
    ] {
        let mut scenario = Scenario::new();
        scenario.steps(vec![
            Step::Start,
            Step::Event(json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": content,
                    "stopReason": "stop"
                }
            })),
            Step::Settle,
        ]);
        let (_live, _fake, mut client) = worker_fixture(&scenario);
        let opened = client.open();
        let turned = client.submit_turn(&opened, "no empty thinking");
        let history = client.wait_terminal(opened.id);
        assert_eq!(
            history.conversation.current_turn.as_ref().unwrap().state,
            OperatorTurnState::Complete
        );
        assert!(thinking_for(&history, turned.identity.turn.0).is_empty());
        assert_eq!(deltas_for(&history, turned.identity.turn.0), "answer");
        let visible = harness::history_text(&history);
        assert!(!visible.contains("SIGNATURE-SENTINEL"), "{visible}");
        assert!(!visible.contains("REDACTED-SENTINEL"), "{visible}");
        assert!(!visible.contains("ENCRYPTED-SENTINEL"), "{visible}");
    }
}

#[test]
fn compaction_phase_is_durable_isolated_and_does_not_duplicate_thinking() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::thinking_delta(0, "before compaction"),
        Step::ThinkingMessageEnd {
            thinking: "before compaction".into(),
            text: String::new(),
            stop: "stop".into(),
        },
        Step::Event(json!({"type": "compaction_start", "reason": "threshold"})),
        // Pi's summary request is separate from the visible assistant stream.
        Step::Event(json!({
            "type": "message_start",
            "message": {"role": "assistant", "content": [], "stopReason": "pending"}
        })),
        Step::Event(json!({
            "type": "message_update",
            "assistantMessageEvent": {
                "type": "thinking_delta", "contentIndex": 0, "delta": "summary reasoning"
            }
        })),
        Step::Event(json!({
            "type": "message_update",
            "assistantMessageEvent": {
                "type": "text_delta", "contentIndex": 1, "delta": "summary answer"
            }
        })),
        Step::Event(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": "summary reasoning"},
                    {"type": "text", "text": "summary answer"}
                ],
                "stopReason": "stop"
            }
        })),
        Step::Event(json!({
            "type": "compaction_end",
            "reason": "threshold",
            "aborted": false,
            "willRetry": false
        })),
        Step::Start,
        Step::ThinkingStart { index: 0 },
        Step::thinking_delta(0, "after compaction"),
        Step::ThinkingMessageEnd {
            thinking: "after compaction".into(),
            text: "final answer".into(),
            stop: "stop".into(),
        },
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "compact then answer");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    assert_eq!(
        thinking_for(&history, turned.identity.turn.0),
        vec![
            "before compaction".to_string(),
            "after compaction".to_string()
        ]
    );
    assert_eq!(deltas_for(&history, turned.identity.turn.0), "final answer");
    let phase: Vec<&str> = history
        .messages
        .iter()
        .filter(|message| message.turn == turned.identity.turn)
        .filter_map(|message| match &message.content {
            OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionStarted) => Some("start"),
            OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionEnded) => Some("end"),
            _ => None,
        })
        .collect();
    assert_eq!(phase, ["start", "end"]);
    let visible = harness::history_text(&history);
    assert!(!visible.contains("summary"), "{visible}");
    assert!(!visible.contains("summary reasoning"), "{visible}");
}

#[test]
fn compaction_failure_keeps_the_start_without_an_end_and_fails_the_turn() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Event(json!({"type": "compaction_start", "reason": "threshold"})),
        Step::Event(json!({
            "type": "compaction_end",
            "reason": "threshold",
            "aborted": false,
            "willRetry": false,
            "errorMessage": "fixture failure"
        })),
    ]);
    let (live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "fail compaction");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert_eq!(
        failed_text(&history).as_deref(),
        Some("Pi request failed; inspect the partial journal before retrying.")
    );
    assert!(history.messages.iter().any(|message| {
        message.turn == turned.identity.turn
            && matches!(
                message.content,
                OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionStarted)
            )
    }));
    assert!(!history.messages.iter().any(|message| {
        matches!(
            message.content,
            OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionEnded)
        )
    }));
    assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
    client.wait_stopped(opened.id);
}

#[test]
fn stop_during_compaction_leaves_no_completed_phase() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Event(json!({"type": "compaction_start", "reason": "threshold"})),
        Step::Hold,
    ]);
    let (live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "stop compaction");
    client.wait_history(opened.id, |history| {
        history.messages.iter().any(|message| {
            message.turn == turned.identity.turn
                && matches!(
                    message.content,
                    OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionStarted)
                )
        })
    });
    client.stop_turn(turned.identity);
    let history = client.wait_stopped(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Interrupted
    );
    assert!(!history.messages.iter().any(|message| {
        matches!(
            message.content,
            OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionEnded)
        )
    }));
    assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
}

#[test]
fn a_failed_tool_result_is_recorded_and_still_completes() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Tool {
            id: "call-failed".into(),
            name: "bash".into(),
            input: json!({"command": "exit 3"}),
            output: "command failed".into(),
            status: "failed",
            truncated: false,
            marker: None,
        },
        Step::assistant("tool done"),
        Step::Settle,
    ]);
    let (_live, _fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    client.submit_turn(&opened, "run a failing command");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    let calls = harness::tool_calls(&history);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "call-failed");
    let outputs = harness::tool_outputs(&history);
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].1, "command failed");
    assert!(history.messages.iter().any(|message| matches!(
        &message.content,
        OperatorMessageContent::Worker(OperatorWorkerEvent::ToolOutput {
            status: OperatorToolStatus::Failed { exit_code: None },
            ..
        })
    )));
}

#[test]
fn admissions_are_sequential_and_no_command_runs_after_a_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let second_marker = dir.path().join("second-tool-ran");
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::SecondAdmission {
            id: "call-one".into(),
            name: "bash".into(),
            input: json!({"command": "printf one"}),
            output: "one".into(),
            second: "call-two".into(),
            second_name: "bash".into(),
            second_input: json!({"command": "printf two"}),
            second_marker: Some(second_marker.clone()),
        },
        Step::Settle,
    ]);
    let (_live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    client.submit_turn(&opened, "two tools");
    let history = client.wait_terminal(opened.id);
    // A peer that offers a second tool before the first result is durable is an
    // integration violation: the worker refuses it and stops the turn.
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert_eq!(
        failed_text(&history).as_deref(),
        Some("Pi request failed; inspect the partial journal before retrying.")
    );
    let calls = harness::tool_calls(&history);
    assert_eq!(
        calls.len(),
        1,
        "only the admitted tool enters the journal: {calls:?}"
    );
    assert_eq!(calls[0].0, "call-one");
    assert!(
        harness::tool_outputs(&history).is_empty(),
        "the refused turn produces no result receipt"
    );
    assert!(
        !second_marker.exists(),
        "a refused second admission must not execute its command"
    );

    let admissions: Vec<Value> = fake.events("admission");
    assert_eq!(admissions.len(), 2);
    assert_eq!(admissions[0]["id"], "call-one");
    assert_eq!(admissions[0]["confirmed"], true);
    assert_eq!(admissions[1]["id"], "call-two");
    assert_eq!(
        admissions[1]["confirmed"], false,
        "the worker must serialize admissions behind the durable result"
    );
    let executed: Vec<Value> = fake.events("executed");
    assert_eq!(executed.len(), 1);
    assert_eq!(executed[0]["id"], "call-one");
}

/// Pi 1.3.0 fills omitted optional `read` arguments with null in the
/// tool_call event while the assistant message omits them (or the reverse).
#[test]
fn a_null_filled_admission_input_is_admitted_and_journals_the_models_arguments() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::ToolWithAdmissionInput {
            id: "call-read".into(),
            name: "read".into(),
            input: json!({"path": "README.md"}),
            admission_input: json!({"path": "README.md", "offset": null, "limit": null}),
            output: "readme".into(),
        },
        Step::assistant("read done"),
        Step::Settle,
    ]);
    let (_live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    client.submit_turn(&opened, "read the readme");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{history:#?}"
    );
    let calls = harness::tool_calls(&history);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2, r#"{"path":"README.md"}"#);
    assert_eq!(fake.events("admission")[0]["confirmed"], true);
}

#[test]
fn an_admission_input_that_differs_from_the_models_call_is_refused_by_name() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::ToolWithAdmissionInput {
            id: "call-read".into(),
            name: "read".into(),
            input: json!({"path": "README.md"}),
            admission_input: json!({"path": "/etc/passwd"}),
            output: "secret".into(),
        },
        Step::Settle,
    ]);
    let (_live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    client.submit_turn(&opened, "read the readme");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert_eq!(
        failed_text(&history).as_deref(),
        Some("Pi tool arguments differ from the model's call; the tool was refused.")
    );
    assert!(harness::tool_calls(&history).is_empty());
    assert_eq!(fake.events("admission")[0]["confirmed"], false);
    assert!(fake.events("executed").is_empty());
}

#[test]
fn a_result_for_an_unadmitted_call_is_refused_without_effects() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("unknown-call-ran");
    let mut scenario = Scenario::new();
    scenario.steps(vec![Step::UnknownResult {
        id: "never-admitted".into(),
        output: "must not land".into(),
        marker: Some(marker.clone()),
    }]);
    let (_live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    client.submit_turn(&opened, "late acknowledgement");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert!(
        !marker.exists(),
        "no command may execute after a refused result acknowledgement"
    );
    let acknowledgements: Vec<Value> = fake.events("result_ack");
    assert!(
        acknowledgements
            .iter()
            .all(|line| line["confirmed"] != true),
        "an unadmitted result is never acknowledged: {acknowledgements:#?}"
    );
    assert!(harness::tool_calls(&history).is_empty());
    assert!(harness::tool_outputs(&history).is_empty());
    assert!(!harness::history_text(&history).contains("must not land"));
}

#[test]
fn provider_and_stderr_sentinels_never_reach_the_journal_settings_or_events() {
    let mut scenario = Scenario::new();
    scenario.startup_stderr(&format!("provider stderr {SENTINEL}"));
    scenario.steps(vec![
        Step::Stderr(format!("mid-turn {SENTINEL}")),
        Step::Event(json!({"type": "notify", "message": SENTINEL})),
        Step::assistant("clean answer"),
        Step::Settle,
    ]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    client.submit_turn(&opened, "keep secrets out");
    let history = client.wait_terminal(opened.id);
    assert!(harness::has_assistant(&history, "clean answer"));

    let registry = Registry::of(&live);
    let attempt = live
        .config
        .join("operator-pi/turns")
        .join(
            history
                .conversation
                .current_turn
                .as_ref()
                .unwrap()
                .identity
                .turn
                .0
                .to_string(),
        )
        .join("session.jsonl");
    let surfaces = [
        ("journal", harness::history_text(&history)),
        ("registry", registry.operator_payload()),
        ("settings", harness::settings_text(&live)),
        ("server events", client.serialized_messages()),
        (
            "native session",
            std::fs::read_to_string(&attempt).unwrap_or_default(),
        ),
        ("fake receipt", serde_json::to_string(&fake.log()).unwrap()),
    ];
    for (surface, text) in surfaces {
        assert!(
            !text.contains(SENTINEL),
            "credential sentinel leaked into {surface}"
        );
    }
    assert!(
        client.messages.len() > 2,
        "the sentinel scan must cover real ServerEvents"
    );
}

#[test]
fn direct_worker_without_a_server_lease_creates_no_profile_side_effects() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ovrcr"))
        .env_clear()
        .env("HOME", home.path())
        .env("OVRCR_HOME", home.path())
        .env("SHELL", "/bin/sh")
        .args([
            "operator",
            "worker",
            "--conversation",
            "1",
            "--turn",
            "1",
            "--session",
            "1",
            "--run",
            "1",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "an unmanaged worker must refuse");
    assert!(!home.path().join("operator-pi").exists());
}

#[test]
fn rpc_child_writes_are_bounded_and_termination_reaps_the_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let scenario = Scenario::new();
    let fake = FakePi::install(dir.path(), dir.path());
    let scenario_path = dir.path().join("scenario.json");
    fake.standalone_script(&scenario, &scenario_path);
    let mut command = Command::new(&fake.wrapper);
    command
        .args(["--mode", "rpc"])
        .env("FAKE_PI_SCENARIO", &scenario_path);
    let mut child = RpcChild::spawn(&mut command, true).unwrap();
    child
        .send(&json!({"id": "one", "type": "get_state"}))
        .unwrap();
    // The response is addressed by the request id, not by arrival order.
    loop {
        match child.next_message(Some(Duration::from_secs(10))).unwrap() {
            RpcMessage::Response(response) => {
                assert_eq!(response.id, "one");
                assert!(response.command == "get_state");
                break;
            }
            RpcMessage::Event(_) => continue,
        }
    }
    let status = child.terminate(Duration::from_millis(500));
    assert!(status.is_some(), "owned fixture group must be reaped");
}

// ------------------------------------------------------------ review findings

/// Finding 1: Pi's parallel executor prepares every admission before executing
/// any tool, which the serial durable-admission handshake cannot satisfy. The
/// extension must register all five tools with `executionMode: "sequential"`;
/// the probe also proves watcher settlement and timeout/cancel/result rules.
#[test]
fn the_extension_forces_sequential_tools_and_bounds_its_bash_timeout() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/operator-pi/extension_probe.mjs");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/pi-operator-extension.mjs");
    assert!(fixture.is_file(), "probe missing: {}", fixture.display());
    let output = Command::new(fake_pi::find_node())
        .arg(&fixture)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "extension probe failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("EXTENSION_PROBE PASS"),
        "probe evidence missing: {stdout}"
    );
}

/// A single assistant message with two tool calls is prepared and executed one
/// at a time; both calls and both durable results are journaled in order.
#[test]
fn one_assistant_message_with_two_tool_calls_journals_both_in_order() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::TwoCallBatch {
            id: "call-read".into(),
            name: "read".into(),
            input: json!({"path": "/tmp/fixture-a"}),
            output: "alpha".into(),
            second: "call-bash".into(),
            second_name: "bash".into(),
            second_input: json!({"command": "printf beta"}),
            second_output: "beta".into(),
        },
        Step::assistant("two calls done"),
        Step::Settle,
    ]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "two tool calls");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{history:#?}\n{fake:#?}",
        fake = fake.log()
    );
    let calls = harness::tool_calls(&history);
    assert_eq!(
        calls
            .iter()
            .map(|(id, name, _)| (id.as_str(), name.as_str()))
            .collect::<Vec<_>>(),
        vec![("call-read", "read"), ("call-bash", "bash")]
    );
    let outputs = harness::tool_outputs(&history);
    assert_eq!(
        outputs
            .iter()
            .map(|(id, output, _)| (id.as_str(), output.as_str()))
            .collect::<Vec<_>>(),
        vec![("call-read", "alpha"), ("call-bash", "beta")]
    );
    let admissions: Vec<Value> = fake.events("admission");
    assert_eq!(admissions.len(), 2, "{admissions:#?}");
    assert!(admissions.iter().all(|line| line["confirmed"] == true));
    assert_eq!(fake.events("result_ack").len(), 2);
    assert_eq!(
        Registry::of(&live).checkpoint(opened.id.0),
        Some(turned.identity.turn.0 as i64)
    );
}

/// Finding 2: the successful path is not best-effort. A refused control reply,
/// a malformed record after abort, or a nonzero exit must fail the turn with no
/// promotion and no superseded-checkpoint deletion.
#[test]
fn an_unclean_shutdown_fails_the_turn_without_promoting_a_checkpoint() {
    for mode in [
        "clear_queue_refused",
        "abort_refused",
        "abort_malformed",
        "exit_nonzero",
    ] {
        let mut scenario = Scenario::new();
        scenario.steps(vec![Step::assistant("shutdown answer"), Step::Settle]);
        match mode {
            "clear_queue_refused" => {
                scenario.set("clear_queue_result", json!("error"));
            }
            "abort_refused" => {
                scenario.set("abort_result", json!("error"));
            }
            "abort_malformed" => {
                scenario.set("abort_records", json!(["not-json\n"]));
            }
            "exit_nonzero" => {
                scenario.set("close_exit_code", json!(3));
            }
            _ => unreachable!(),
        }
        let (live, fake, mut client) = worker_fixture(&scenario);
        let opened = client.open();
        let turned = client.submit_turn(&opened, "shut down cleanly");
        let history = client.wait_terminal(opened.id);
        assert_eq!(
            history.conversation.current_turn.as_ref().unwrap().state,
            OperatorTurnState::Error,
            "{mode}: {history:#?}\n{}",
            serde_json::to_string(&fake.log()).unwrap()
        );
        assert_eq!(
            failed_text(&history).as_deref(),
            Some("Pi request failed; inspect the partial journal before retrying."),
            "{mode}"
        );
        assert!(
            !harness::history_text(&history).contains("Completed"),
            "{mode}: an unclean shutdown must not commit Completed"
        );
        assert_eq!(
            Registry::of(&live).checkpoint(opened.id.0),
            None,
            "{mode}: no checkpoint promotion"
        );
        let attempt = live
            .config
            .join("operator-pi/turns")
            .join(turned.identity.turn.0.to_string());
        assert!(
            !attempt.join("session.jsonl").exists(),
            "{mode}: the native file must not be promoted"
        );
        assert!(
            harness::has_assistant(&history, "shutdown answer"),
            "{mode}: committed visible text stays"
        );
        client.wait_stopped(opened.id);
    }
}

/// Finding 3: Pi's session manager skips malformed JSON lines, so a checkpoint
/// that is valid only in its header must not be resumed. Every record is
/// validated during the copy, and the source bytes are preserved.
#[test]
fn a_checkpoint_with_a_malformed_record_fails_closed_and_preserves_bytes() {
    use std::io::Write;

    let mut first = Scenario::new();
    first.steps(vec![Step::assistant("checkpoint base"), Step::Settle]);
    let (live, fake, mut client) = worker_fixture(&first);
    let opened = client.open();
    let turn_one = client.submit_turn(&opened, "base");
    client.wait_history(opened.id, |history| {
        history.conversation.current_turn.as_ref().unwrap().state == OperatorTurnState::Complete
    });
    client.wait_stopped(opened.id);
    let checkpoint = live
        .config
        .join("operator-pi/turns")
        .join(turn_one.identity.turn.0.to_string())
        .join("session.jsonl");
    assert!(checkpoint.is_file());
    std::fs::OpenOptions::new()
        .append(true)
        .open(&checkpoint)
        .unwrap()
        .write_all(b"not-json\n")
        .unwrap();
    let corrupted = std::fs::read(&checkpoint).unwrap();

    let mut second = Scenario::new();
    second.steps(vec![Step::assistant("must not resume")]);
    fake.script(&second);
    fake.clear_log();
    let summary = client.current().unwrap();
    let turn_two = client.submit_turn(&summary, "resume the corrupted checkpoint");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert_eq!(
        failed_text(&history).as_deref(),
        Some("Operator Pi context is unavailable; saved data was preserved.")
    );
    assert!(
        fake.log().iter().all(|line| line["event"] != "prompt"),
        "no prompt may follow a refused checkpoint"
    );
    assert_eq!(
        Registry::of(&live).checkpoint(opened.id.0),
        Some(turn_one.identity.turn.0 as i64),
        "the checkpoint reference is unchanged"
    );
    assert_eq!(
        std::fs::read(&checkpoint).unwrap(),
        corrupted,
        "the original checkpoint bytes are preserved"
    );
    let attempt = live
        .config
        .join("operator-pi/turns")
        .join(turn_two.identity.turn.0.to_string());
    assert!(attempt.is_dir(), "the attempt evidence is preserved");
    assert!(
        !attempt.join("session.jsonl").exists(),
        "a refused copy leaves no partial checkpoint behind"
    );
    client.wait_stopped(opened.id);
}

/// Finding 4: Pi validates the tool and its arguments before the extension hook,
/// so an unknown tool or invalid arguments reaches an execution end with no
/// admission and no durable receipt. That must fail the turn closed.
#[test]
fn an_execution_without_the_admission_dialog_fails_the_turn() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::UnadmittedExecution {
            id: "call-unadmitted".into(),
            name: "grep".into(),
            input: json!({"pattern": "x"}),
            output: "Tool grep not found".into(),
        },
        Step::ModelRequest,
        Step::assistant("must not reach the model"),
        Step::Settle,
    ]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "bypass admission");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error,
        "{history:#?}\n{}",
        serde_json::to_string(&fake.log()).unwrap()
    );
    assert_eq!(
        failed_text(&history).as_deref(),
        Some("Pi request failed; inspect the partial journal before retrying.")
    );
    assert!(
        harness::tool_calls(&history).is_empty(),
        "an unadmitted execution never gets a tool call receipt"
    );
    assert!(
        harness::tool_outputs(&history).is_empty(),
        "an unadmitted execution never gets a tool output receipt"
    );
    assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
    assert!(
        !harness::history_text(&history).contains("Completed"),
        "no Completed after an unadmitted execution"
    );
    let attempt = live
        .config
        .join("operator-pi/turns")
        .join(turned.identity.turn.0.to_string());
    assert!(!attempt.join("session.jsonl").exists());
    client.wait_stopped(opened.id);
}

/// Finding 5: a timed-out tool result is never acknowledged. Pi must not start
/// another model request, and the turn stops with no promoted checkpoint.
#[test]
fn a_timed_out_tool_result_is_not_acknowledged_and_stops_the_turn() {
    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::Tool {
            id: "call-timeout".into(),
            name: "bash".into(),
            input: json!({"command": "sleep 30", "timeout": 0.1}),
            output: "Command timed out after 0.1 seconds".into(),
            status: "timedout",
            truncated: false,
            marker: None,
        },
        Step::ModelRequest,
        Step::assistant("must not reach the model"),
        Step::Settle,
    ]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let turned = client.submit_turn(&opened, "time out a tool");
    let history = client.wait_terminal(opened.id);
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Interrupted,
        "{history:#?}"
    );
    let acknowledgements: Vec<Value> = fake.events("result_ack");
    assert_eq!(acknowledgements.len(), 1, "{acknowledgements:#?}");
    assert_eq!(acknowledgements[0]["id"], "call-timeout");
    assert_eq!(
        acknowledgements[0]["confirmed"], false,
        "a timed-out result must never be acknowledged"
    );
    assert!(
        fake.events("model_request").is_empty(),
        "no further model request may follow a timeout: {:#?}",
        fake.log()
    );
    assert!(
        !deltas_for(&history, turned.identity.turn.0).contains("must not reach the model"),
        "the agent loop was released after the timeout"
    );
    assert!(history.messages.iter().any(|message| matches!(
        &message.content,
        OperatorMessageContent::Worker(OperatorWorkerEvent::ToolOutput {
            id,
            status: OperatorToolStatus::TimedOut,
            ..
        }) if id == "call-timeout"
    )));
    assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
    assert!(!harness::history_text(&history).contains("Completed"));
    client.wait_stopped(opened.id);
}

/// Finding 6: a peer that streams harmless notifications while withholding the
/// required control reply cannot defer the deadline; it is checked on every
/// iteration, not only on an idle poll.
#[test]
fn a_streaming_peer_cannot_defer_a_control_deadline() {
    let mut scenario = Scenario::new();
    scenario.set("hang_command", json!("clear_queue"));
    scenario.set("hang_flood", json!(true));
    scenario.steps(vec![Step::assistant("deadline answer"), Step::Settle]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    let started = std::time::Instant::now();
    client.submit_turn(&opened, "hold the control reply");
    let history = client.wait_terminal(opened.id);
    let elapsed = started.elapsed();
    assert_eq!(
        history.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error,
        "{history:#?}"
    );
    assert_eq!(
        failed_text(&history).as_deref(),
        Some("Pi request failed; inspect the partial journal before retrying.")
    );
    assert!(
        elapsed < Duration::from_secs(15),
        "the 5s control bound held despite streamed events: {elapsed:?}"
    );
    let hung = fake
        .log()
        .iter()
        .filter(|line| line["event"] == "command" && line["hung"] == true)
        .count();
    assert_nonzero(hung, "hung control command receipts");
    assert_nonzero(
        fake.events("hang_flood").len(),
        "peer flood receipts while withholding the control reply",
    );
    assert_eq!(Registry::of(&live).checkpoint(opened.id.0), None);
    client.wait_stopped(opened.id);
}

#[test]
fn manual_compact_cold_and_with_instructions_promotes_compacted_checkpoint_and_updates_session_info()
 {
    let mut first = Scenario::new();
    first.set(
        "assistant_usage",
        json!({
            "input": 800,
            "output": 150,
            "cacheRead": 200,
            "cacheWrite": 100,
            "totalTokens": 1250,
            "cost": { "total": 0.0125 }
        }),
    );
    first.steps(vec![Step::assistant("First turn answer."), Step::Settle]);
    let (live, fake, mut client) = worker_fixture(&first);
    let opened = client.open();

    // Before the first checkpoint, `/compact` is refused cleanly without spawning Pi.
    match client.compact(&opened, None) {
        ovrcr::protocol::Response::Error { message, .. } => {
            assert!(
                message.contains("before the first completed turn"),
                "{message}"
            );
        }
        other => panic!("expected refusal on empty conversation, got {other:?}"),
    }
    assert!(fake.log().is_empty());

    let turn_one = client.submit_turn(&opened, "seed conversation");
    client.wait_history(opened.id, |history| {
        history.conversation.current_turn.as_ref().unwrap().state == OperatorTurnState::Complete
    });
    let seeded = client.wait_stopped(opened.id);
    assert_eq!(
        Registry::of(&live).checkpoint(opened.id.0),
        Some(turn_one.identity.turn.0 as i64)
    );

    let mut compact_scenario = first.clone();
    compact_scenario.compact_mode("ok");
    compact_scenario.set("compact_tokens_before", json!(4200));
    fake.script(&compact_scenario);

    let turn_two = client.compact_turn(&seeded.conversation, Some("keep only test results"));
    let compacted = client.wait_terminal(opened.id);
    assert_eq!(
        compacted.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete,
        "{compacted:#?}\n{:#?}",
        fake.log()
    );
    client.wait_stopped(opened.id);

    let compacts = fake.events("compact");
    assert_eq!(compacts.len(), 1, "{compacts:#?}");
    assert_eq!(compacts[0]["customInstructions"], "keep only test results");

    let turn_two_messages: Vec<_> = compacted
        .messages
        .iter()
        .filter(|m| m.turn == turn_two.identity.turn)
        .map(|m| &m.content)
        .collect();
    assert!(matches!(
        turn_two_messages.first(),
        Some(OperatorMessageContent::Compaction {
            instructions: Some(instructions)
        }) if instructions == "keep only test results"
    ));
    assert!(turn_two_messages.iter().any(|content| matches!(
        content,
        OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionStarted)
    )));
    assert!(turn_two_messages.iter().any(|content| matches!(
        content,
        OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionEnded)
    )));
    assert!(turn_two_messages.iter().any(|content| matches!(
        content,
        OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionSummary {
            summary,
            tokens_before: 4200,
        }) if summary == "Compacted summary (keep only test results)"
    )));
    assert_eq!(
        Registry::of(&live).checkpoint(opened.id.0),
        Some(turn_two.identity.turn.0 as i64)
    );

    // `/session` (`SessionInfo`) parses the compacted checkpoint cleanly: trailing
    // compaction clears pre-compaction context_tokens while accumulating usage.
    let session_info = match client.exchange(Request::Operator(
        ovrcr::protocol::OperatorRequest::SessionInfo {
            conversation: opened.id,
        },
    )) {
        ovrcr::protocol::Response::Operator(ovrcr::protocol::OperatorResponse::SessionInfo(
            info,
        )) => info,
        other => panic!("expected SessionInfo, got {other:?}"),
    };
    assert_eq!(session_info.context_window.used_tokens, None);
    assert_eq!(session_info.tokens.total, 1250 + 380);

    // A subsequent prompt turn resumes from the compacted checkpoint cleanly.
    let mut third = first.clone();
    third.steps(vec![Step::assistant("Post-compact reply."), Step::Settle]);
    fake.script(&third);
    let summary = client.current().unwrap();
    let turn_three = client.submit_turn(&summary, "after compaction");
    let final_history = client.wait_terminal(opened.id);
    assert_eq!(
        final_history
            .conversation
            .current_turn
            .as_ref()
            .unwrap()
            .state,
        OperatorTurnState::Complete
    );
    assert!(harness::has_assistant(
        &final_history,
        "Post-compact reply."
    ));
    assert_eq!(
        Registry::of(&live).checkpoint(opened.id.0),
        Some(turn_three.identity.turn.0 as i64)
    );
    client.wait_stopped(opened.id);
}

#[test]
fn manual_compact_on_warm_watch_leased_worker_reuses_run_and_preserves_lease() {
    let mut scenario = Scenario::new();
    scenario.prompt_steps(vec![
        vec![
            Step::WatchStatus(1),
            Step::assistant("Watching session."),
            Step::Settle,
        ],
        vec![
            Step::WatchStatus(0),
            Step::assistant("Watch complete."),
            Step::Settle,
        ],
    ]);
    scenario.compact_mode("ok");
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();

    let turn_one = client.submit_turn(&opened, "start watch");
    let leased = client.wait_history(opened.id, |history| {
        history
            .conversation
            .current_turn
            .as_ref()
            .is_some_and(|t| t.state == OperatorTurnState::Complete)
            && !history.conversation.worker_stopped
    });

    let turn_two = client.compact_turn(&leased.conversation, None);
    assert_eq!(turn_two.identity.run, turn_one.identity.run);
    let compacted = client.wait_history(opened.id, |history| {
        history.conversation.current_turn.as_ref().is_some_and(|t| {
            t.identity.turn == turn_two.identity.turn && t.state == OperatorTurnState::Complete
        })
    });
    assert!(
        !compacted.conversation.worker_stopped,
        "warm watch lease must survive /compact"
    );
    assert_eq!(
        fake.events("start").len(),
        1,
        "warm /compact must reuse the existing Pi process"
    );
    let compacts = fake.events("compact");
    assert_eq!(compacts.len(), 1);
    assert!(compacts[0]["customInstructions"].is_null());
    assert_eq!(
        Registry::of(&live).checkpoint(opened.id.0),
        Some(turn_two.identity.turn.0 as i64)
    );

    let turn_three = client.submit_turn(&compacted.conversation, "finish watch");
    assert_eq!(turn_three.identity.run, turn_one.identity.run);
    let finished = client.wait_stopped(opened.id);
    assert_eq!(
        finished.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Complete
    );
    assert!(harness::has_assistant(&finished, "Watch complete."));
}

#[test]
fn stop_during_manual_compact_aborts_pi_and_rolls_back_cold_and_warm_sessions() {
    for (warm, abort_first) in [(false, false), (true, true)] {
        let mut scenario = Scenario::new();
        scenario.compact_mode("hold");
        scenario.set("compact_dirty_before_abort", json!(true));
        scenario.set("abort_before_compact_response", json!(abort_first));
        if warm {
            scenario.prompt_steps(vec![
                vec![
                    Step::WatchStatus(1),
                    Step::assistant("Warm baseline."),
                    Step::Settle,
                ],
                vec![
                    Step::WatchStatus(0),
                    Step::assistant("After stopped compact."),
                    Step::Settle,
                ],
            ]);
        } else {
            scenario.steps(vec![Step::assistant("Cold baseline."), Step::Settle]);
        }

        let (live, fake, mut client) = worker_fixture(&scenario);
        let opened = client.open();
        let turn_one = client.submit_turn(&opened, "seed");
        let after_one = if warm {
            client.wait_history(opened.id, |history| {
                history
                    .conversation
                    .current_turn
                    .as_ref()
                    .is_some_and(|t| t.state == OperatorTurnState::Complete)
                    && !history.conversation.worker_stopped
            })
        } else {
            client.wait_history(opened.id, |history| {
                history
                    .conversation
                    .current_turn
                    .as_ref()
                    .is_some_and(|t| t.state == OperatorTurnState::Complete)
            });
            client.wait_stopped(opened.id)
        };
        let checkpoint_path = live
            .config
            .join("operator-pi/turns")
            .join(turn_one.identity.turn.0.to_string())
            .join("session.jsonl");
        let baseline_bytes = std::fs::read(&checkpoint_path).unwrap();

        let turn_two = client.compact_turn(&after_one.conversation, Some("focus on blockers"));
        client.wait_history(opened.id, |history| {
            history.messages.iter().any(|m| {
                m.turn == turn_two.identity.turn
                    && matches!(
                        m.content,
                        OperatorMessageContent::Worker(OperatorWorkerEvent::CompactionStarted)
                    )
            })
        });
        client.stop_turn(turn_two.identity);
        let after_stop = if warm {
            client.wait_history(opened.id, |history| {
                history.conversation.current_turn.as_ref().is_some_and(|t| {
                    t.identity.turn == turn_two.identity.turn
                        && t.state == OperatorTurnState::Interrupted
                })
            })
        } else {
            client.wait_stopped(opened.id)
        };

        assert_eq!(
            after_stop.conversation.current_turn.as_ref().unwrap().state,
            OperatorTurnState::Interrupted
        );
        assert!(!after_stop.messages.iter().any(|m| {
            m.turn == turn_two.identity.turn
                && matches!(
                    m.content,
                    OperatorMessageContent::Worker(
                        OperatorWorkerEvent::CompactionEnded
                            | OperatorWorkerEvent::CompactionSummary { .. }
                    )
                )
        }));
        assert_eq!(
            Registry::of(&live).checkpoint(opened.id.0),
            Some(turn_one.identity.turn.0 as i64)
        );
        assert_eq!(std::fs::read(&checkpoint_path).unwrap(), baseline_bytes);

        if warm {
            assert!(
                !after_stop.conversation.worker_stopped,
                "warm lease must stay alive after Stop rollback on /compact"
            );
            let turn_three = client.submit_turn(&after_stop.conversation, "continue after stop");
            assert_eq!(turn_three.identity.run, turn_one.identity.run);
            let finished = client.wait_stopped(opened.id);
            assert!(harness::has_assistant(&finished, "After stopped compact."));
        }
        let _ = fake;
    }
}

#[test]
fn manual_compact_failures_and_corrupt_snapshot_roll_back_without_promoting_or_leaking_provider_errors()
 {
    for (mode, expected_message) in [
        (
            "already_compacted",
            "Operator context is already compacted.",
        ),
        ("too_small", "Operator context has nothing to compact yet."),
        (
            "error",
            "Pi request failed; inspect the partial journal before retrying.",
        ),
        (
            "corrupt_session",
            "Operator Pi context is unavailable; saved data was preserved.",
        ),
    ] {
        let mut scenario = Scenario::new();
        scenario.steps(vec![Step::assistant("Seed turn."), Step::Settle]);
        scenario.compact_mode(mode);
        scenario.set("compact_error", json!(format!("provider boom {SENTINEL}")));
        let (live, _fake, mut client) = worker_fixture(&scenario);
        let opened = client.open();
        let turn_one = client.submit_turn(&opened, "seed");
        client.wait_history(opened.id, |history| {
            history.conversation.current_turn.as_ref().unwrap().state == OperatorTurnState::Complete
        });
        let seeded = client.wait_stopped(opened.id);
        let checkpoint_path = live
            .config
            .join("operator-pi/turns")
            .join(turn_one.identity.turn.0.to_string())
            .join("session.jsonl");
        let baseline_bytes = std::fs::read(&checkpoint_path).unwrap();

        let turn_two = client.compact_turn(&seeded.conversation, None);
        let failed = client.wait_terminal(opened.id);
        client.wait_stopped(opened.id);

        assert_eq!(
            failed.conversation.current_turn.as_ref().unwrap().state,
            OperatorTurnState::Error,
            "mode={mode}: {failed:#?}"
        );
        assert_eq!(
            failed_text(&failed).as_deref(),
            Some(expected_message),
            "mode={mode}"
        );
        assert!(!harness::history_text(&failed).contains(SENTINEL));
        assert!(!failed.messages.iter().any(|m| {
            m.turn == turn_two.identity.turn
                && matches!(
                    m.content,
                    OperatorMessageContent::Worker(
                        OperatorWorkerEvent::CompactionSummary { .. }
                            | OperatorWorkerEvent::Completed { .. }
                    )
                )
        }));
        assert_eq!(
            Registry::of(&live).checkpoint(opened.id.0),
            Some(turn_one.identity.turn.0 as i64),
            "mode={mode}: pre-compaction checkpoint must remain authoritative"
        );
        assert_eq!(std::fs::read(&checkpoint_path).unwrap(), baseline_bytes);
    }
}

#[test]
fn tree_target_restores_leaf_on_cold_start_and_warm_rollback_and_tracks_entry_ids() {
    use ovrcr::protocol::{OperatorRequest, OperatorResponse, OperatorTreeEntryKind};

    let mut scenario = Scenario::new();
    scenario.steps(vec![Step::assistant("Root answer."), Step::Settle]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();

    // 1. Complete Turn 1 (root) and Turn 2 (Branch A).
    let turn_one = client.submit_turn(&opened, "root prompt");
    let after_one = client.wait_stopped(opened.id);
    scenario.steps(vec![Step::assistant("Branch A answer."), Step::Settle]);
    fake.script(&scenario);
    let turn_two = client.submit_turn(&after_one.conversation, "branch A prompt");
    let after_two = client.wait_stopped(opened.id);

    // Inspect Tree via real Server -> verify unwrapped prompts + 2 user + 2 assistant entries.
    let Response::Operator(OperatorResponse::Tree(tree_initial)) =
        client.exchange(Request::Operator(OperatorRequest::Tree {
            conversation: opened.id,
        }))
    else {
        panic!("expected Tree");
    };
    let user_entries: Vec<_> = tree_initial
        .entries
        .iter()
        .filter(|e| e.kind == OperatorTreeEntryKind::User)
        .collect();
    let assistant_entries: Vec<_> = tree_initial
        .entries
        .iter()
        .filter(|e| matches!(e.kind, OperatorTreeEntryKind::Assistant { .. }))
        .collect();
    assert_eq!(user_entries.len(), 2);
    assert_eq!(user_entries[0].preview, "root prompt");
    assert_eq!(user_entries[1].preview, "branch A prompt");
    assert_eq!(assistant_entries.len(), 2);
    let turn_one_assistant_id = assistant_entries[0].id.clone();
    let turn_two_user_id = user_entries[1].id.clone();

    // Verify worker recorded `pi_first_entry_id` and `pi_leaf_entry_id` in SQLite for both turns!
    {
        let db = rusqlite::Connection::open(ovrcr::config::database_path(&live.config)).unwrap();
        let (t1_first, t1_leaf): (Option<String>, Option<String>) = db
            .query_row(
                "SELECT pi_first_entry_id, pi_leaf_entry_id FROM operator_turns WHERE id=?1",
                [turn_one.identity.turn.0 as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let (t2_first, t2_leaf): (Option<String>, Option<String>) = db
            .query_row(
                "SELECT pi_first_entry_id, pi_leaf_entry_id FROM operator_turns WHERE id=?1",
                [turn_two.identity.turn.0 as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(t1_first.is_some());
        assert_eq!(t1_leaf.as_deref(), Some(turn_one_assistant_id.as_str()));
        assert!(t2_first.is_some());
        assert!(t2_leaf.is_some());
    }

    // 2. NavigateTree to `turn_two_user_id` (user rewind -> rewinds active leaf to `turn_one_assistant_id`).
    let Response::Operator(OperatorResponse::TreeNavigated(rewound)) =
        client.exchange(Request::Operator(OperatorRequest::NavigateTree {
            conversation: opened.id,
            expected_run: after_two.conversation.run,
            target_entry_id: turn_two_user_id.clone(),
            summarize: None,
        }))
    else {
        panic!("expected TreeNavigated");
    };
    assert_eq!(
        rewound.current_leaf_id.as_deref(),
        Some(turn_one_assistant_id.as_str())
    );
    assert_eq!(rewound.editor_text.as_deref(), Some("branch A prompt"));

    // 3. Test warm rollback re-applying `tree_target_id`:
    // Start Turn 3 cold with `tree_target_id = Some(turn_two_user_id)`. During Turn 3, set active watch = 1
    // and hold until Stop aborts Turn 3 -> worker rolls back via `switch_session` AND re-applies `tree_target_id`,
    // then Turn 4 runs warm on the same worker and branches from `turn_one_assistant_id`!
    let reached_hold = live.root.path().join("tree-rollback-hold");
    fake.clear_log();
    scenario.prompt_steps(vec![
        vec![
            Step::WatchStatus(1),
            Step::Delta("partial before abort".into()),
            Step::Tool {
                id: "touch-hold".into(),
                name: "write".into(),
                input: json!({"path": reached_hold.display().to_string(), "content": "ready"}),
                output: "ok".into(),
                status: "succeeded",
                truncated: false,
                marker: Some(reached_hold.clone()),
            },
            Step::Hold,
        ],
        vec![
            Step::WatchStatus(0),
            Step::assistant("Branch B answer after rollback."),
            Step::Settle,
        ],
    ]);
    fake.script(&scenario);

    let turn_three = client.submit_turn(&rewound.conversation, "aborted branch attempt");
    let deadline = std::time::Instant::now() + harness::BUDGET;
    while !reached_hold.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "turn 3 did not reach hold"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        client.exchange(Request::Operator(OperatorRequest::Stop {
            identity: turn_three.identity,
        })),
        Response::Operator(OperatorResponse::Stopped(_))
    ));
    let after_abort = client.wait_history(opened.id, |h| {
        h.conversation.current_turn.as_ref().is_some_and(|t| {
            t.identity == turn_three.identity && t.state == OperatorTurnState::Interrupted
        })
    });
    assert!(
        after_abort.conversation.worker_live,
        "leased worker stays warm across aborted Turn 3"
    );

    // Submit Turn 4 warm on the same worker!
    let turn_four = client.submit_turn(&after_abort.conversation, "branch B prompt");
    assert_eq!(turn_four.identity.run, turn_three.identity.run);
    let after_four = client.wait_stopped(opened.id);
    assert!(harness::has_assistant(
        &after_four,
        "Branch B answer after rollback."
    ));

    // Verify fake-pi executed `/ovrcr_tree_control` TWICE (once on cold start, once after rollback switch_session),
    // and that Turn 4's prompt had `parentLeafId == turn_one_assistant_id`!
    let tree_navs = fake.events("tree_navigated");
    assert_eq!(
        tree_navs.len(),
        2,
        "expected cold + rollback tree_navigated events: {:#?}",
        fake.log()
    );
    for nav in &tree_navs {
        assert_eq!(nav["targetId"], turn_two_user_id);
        assert_eq!(nav["leafId"], turn_one_assistant_id);
    }
    let prompts = fake.events("prompt");
    assert_eq!(prompts.len(), 2, "{prompts:#?}");
    assert_eq!(prompts[0]["parentLeafId"], turn_one_assistant_id);
    assert_eq!(prompts[1]["parentLeafId"], turn_one_assistant_id);

    // And SQLite cleared `pi_tree_target_id = NULL` once Turn 4 completed, while `Tree` shows both sibling branches!
    let Response::Operator(OperatorResponse::Tree(final_tree)) =
        client.exchange(Request::Operator(OperatorRequest::Tree {
            conversation: opened.id,
        }))
    else {
        panic!("expected final Tree");
    };
    let branch_children: Vec<_> = final_tree
        .entries
        .iter()
        .filter(|e| e.parent_id.as_deref() == Some(turn_one_assistant_id.as_str()))
        .collect();
    assert_eq!(
        branch_children.len(),
        2,
        "both Branch A and Branch B user prompts must hang off Turn 1's assistant leaf: {final_tree:#?}"
    );
}

#[test]
fn unsolicited_tree_control_dialog_is_rejected_and_fails_the_turn() {
    let marker = tempfile::NamedTempFile::new().unwrap().into_temp_path();
    let marker_path = marker.to_path_buf();
    drop(marker);

    let mut scenario = Scenario::new();
    scenario.steps(vec![
        Step::UnsolicitedTreeControl {
            target_id: "u1".into(),
            marker: Some(marker_path.clone()),
        },
        Step::assistant("must never complete"),
        Step::Settle,
    ]);
    let (_live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();
    client.submit_turn(&opened, "trigger unsolicited tree confirm");
    let failed = client.wait_terminal(opened.id);
    client.wait_stopped(opened.id);

    assert_eq!(
        failed.conversation.current_turn.as_ref().unwrap().state,
        OperatorTurnState::Error
    );
    assert_eq!(
        failed_text(&failed).as_deref(),
        Some("Unsupported Pi interaction; the turn was stopped.")
    );
    assert!(!marker_path.exists());
    let unsolicited = fake.events("unsolicited_tree_control");
    assert_eq!(unsolicited.len(), 1);
    assert_eq!(unsolicited[0]["confirmed"], false);
}

#[test]
fn branch_summary_turn_records_summary_advances_branch_and_applies_prior_tree_target() {
    use ovrcr::protocol::{
        OperatorBranchSummaryRequest, OperatorRequest, OperatorResponse, OperatorTreeEntryKind,
    };

    let mut scenario = Scenario::new();
    scenario.steps(vec![Step::assistant("Root answer."), Step::Settle]);
    let (_live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();

    // Turn 1: root
    let turn_one = client.submit_turn(&opened, "root prompt");
    let after_one = client.wait_stopped(opened.id);

    // Turn 2: Branch A
    scenario.steps(vec![Step::assistant("Branch A answer."), Step::Settle]);
    fake.script(&scenario);
    let _turn_two = client.submit_turn(&after_one.conversation, "branch A prompt");
    let after_two = client.wait_stopped(opened.id);

    let Response::Operator(OperatorResponse::Tree(tree_after_two)) =
        client.exchange(Request::Operator(OperatorRequest::Tree {
            conversation: opened.id,
        }))
    else {
        panic!("expected Tree");
    };
    let turn_one_assistant_id = tree_after_two
        .entries
        .iter()
        .find(|e| e.preview == "Root answer.")
        .unwrap()
        .id
        .clone();
    let turn_two_user_id = tree_after_two
        .entries
        .iter()
        .find(|e| e.preview == "branch A prompt")
        .unwrap()
        .id
        .clone();
    let turn_two_assistant_id = tree_after_two
        .entries
        .iter()
        .find(|e| e.preview == "Branch A answer.")
        .unwrap()
        .id
        .clone();

    // Zero-token rewind to Turn 2's user node, then run Turn 3 (Branch B) so checkpoint_turn = Turn 3 (Branch B).
    let Response::Operator(OperatorResponse::TreeNavigated(rewound_for_b)) =
        client.exchange(Request::Operator(OperatorRequest::NavigateTree {
            conversation: opened.id,
            expected_run: after_two.conversation.run,
            target_entry_id: turn_two_user_id.clone(),
            summarize: None,
        }))
    else {
        panic!("expected TreeNavigated");
    };
    scenario.steps(vec![Step::assistant("Branch B answer."), Step::Settle]);
    fake.script(&scenario);
    let _turn_three = client.submit_turn(&rewound_for_b.conversation, "branch B prompt");
    let after_three = client.wait_stopped(opened.id);

    // Zero-token switch back to Branch A's assistant leaf (`pi_tree_target_id = Some(turn_two_assistant_id)`).
    let Response::Operator(OperatorResponse::TreeNavigated(switched_to_a)) =
        client.exchange(Request::Operator(OperatorRequest::NavigateTree {
            conversation: opened.id,
            expected_run: after_three.conversation.run,
            target_entry_id: turn_two_assistant_id.clone(),
            summarize: None,
        }))
    else {
        panic!("expected TreeNavigated back to Branch A");
    };

    // Now summarize Branch A while rewinding to `turn_two_user_id` with custom instructions!
    fake.clear_log();
    let Response::Operator(OperatorResponse::TreeNavigated(summary_nav)) =
        client.exchange(Request::Operator(OperatorRequest::NavigateTree {
            conversation: opened.id,
            expected_run: switched_to_a.conversation.run,
            target_entry_id: turn_two_user_id.clone(),
            summarize: Some(OperatorBranchSummaryRequest {
                instructions: Some("focus on branch A decisions".into()),
            }),
        }))
    else {
        panic!("expected TreeNavigated with submitted branch-summary turn");
    };
    let summary_turn = summary_nav
        .submitted
        .as_ref()
        .expect("branch summary must submit a worker turn");
    assert_eq!(summary_nav.editor_text.as_deref(), Some("branch A prompt"));

    let after_summary = client.wait_stopped(opened.id);
    assert_eq!(
        after_summary
            .conversation
            .current_turn
            .as_ref()
            .map(|t| (t.identity, t.state)),
        Some((summary_turn.identity, OperatorTurnState::Complete))
    );
    assert!(
        after_summary.messages.iter().any(|m| {
            m.turn == summary_turn.identity.turn
                && matches!(
                    &m.content,
                    OperatorMessageContent::BranchSummary {
                        target_entry_id,
                        instructions: Some(inst),
                    } if target_entry_id == &turn_two_user_id && inst == "focus on branch A decisions"
                )
        }),
        "missing BranchSummary opener: {after_summary:#?}"
    );
    assert!(
        after_summary.messages.iter().any(|m| {
            m.turn == summary_turn.identity.turn
                && matches!(
                    &m.content,
                    OperatorMessageContent::Worker(OperatorWorkerEvent::BranchSummary { summary })
                        if summary == "Branch summary (focus on branch A decisions)"
                )
        }),
        "missing BranchSummary worker event: {after_summary:#?}"
    );
    // Active branch history now contains Turn 1 + Turn 4 (BranchSummary), hiding abandoned Branch A & Branch B turns!
    let visible_turns: Vec<u64> = after_summary
        .messages
        .iter()
        .fold(Vec::new(), |mut acc, m| {
            if !acc.contains(&m.turn.0) {
                acc.push(m.turn.0);
            }
            acc
        });
    assert_eq!(
        visible_turns,
        vec![turn_one.identity.turn.0, summary_turn.identity.turn.0]
    );

    // Fake-pi must have applied `pi_tree_target_id` (`turn_two_assistant_id`, summarize: false) FIRST,
    // then summarized from `fromId == turn_two_assistant_id`!
    let nav_events = fake.events("tree_navigated");
    assert_eq!(nav_events.len(), 2, "{nav_events:#?}");
    assert_eq!(nav_events[0]["targetId"], turn_two_assistant_id);
    assert_eq!(nav_events[0]["summarized"], false);
    assert_eq!(nav_events[1]["targetId"], turn_two_user_id);
    assert_eq!(nav_events[1]["summarized"], true);
    assert_eq!(nav_events[1]["fromId"], turn_two_assistant_id);
    assert_eq!(
        nav_events[1]["customInstructions"],
        "focus on branch A decisions"
    );

    let Response::Operator(OperatorResponse::Tree(tree_after_summary)) =
        client.exchange(Request::Operator(OperatorRequest::Tree {
            conversation: opened.id,
        }))
    else {
        panic!("expected Tree after summary");
    };
    let summary_entry = tree_after_summary
        .entries
        .iter()
        .find(|e| e.kind == OperatorTreeEntryKind::BranchSummary)
        .expect("branch_summary entry in tree");
    assert_eq!(
        summary_entry.parent_id.as_deref(),
        Some(turn_one_assistant_id.as_str())
    );
    assert_eq!(
        tree_after_summary.current_leaf_id.as_deref(),
        Some(summary_entry.id.as_str())
    );

    // Follow-up prompt Turn 5 continues from the branch_summary leaf!
    fake.clear_log();
    scenario.steps(vec![Step::assistant("Post-summary answer."), Step::Settle]);
    fake.script(&scenario);
    let _turn_five = client.submit_turn(&after_summary.conversation, "post-summary prompt");
    let after_five = client.wait_stopped(opened.id);
    assert!(harness::has_assistant(&after_five, "Post-summary answer."));
    let prompts = fake.events("prompt");
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0]["parentLeafId"], summary_entry.id);
}

#[test]
fn branch_summary_turn_stop_and_failure_preserve_checkpoint_and_active_branch() {
    use ovrcr::protocol::{OperatorBranchSummaryRequest, OperatorRequest, OperatorResponse};

    let mut scenario = Scenario::new();
    scenario.steps(vec![Step::assistant("Root answer."), Step::Settle]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    let opened = client.open();

    let _turn_one = client.submit_turn(&opened, "root prompt");
    let after_one = client.wait_stopped(opened.id);

    scenario.steps(vec![Step::assistant("Branch A answer."), Step::Settle]);
    fake.script(&scenario);
    let turn_two = client.submit_turn(&after_one.conversation, "branch A prompt");
    let after_two = client.wait_stopped(opened.id);

    let Response::Operator(OperatorResponse::Tree(tree_before)) =
        client.exchange(Request::Operator(OperatorRequest::Tree {
            conversation: opened.id,
        }))
    else {
        panic!("expected Tree");
    };
    let turn_two_user_id = tree_before
        .entries
        .iter()
        .find(|e| e.preview == "branch A prompt")
        .unwrap()
        .id
        .clone();
    let turn_two_assistant_id = tree_before
        .entries
        .iter()
        .find(|e| e.preview == "Branch A answer.")
        .unwrap()
        .id
        .clone();

    let checkpoint_path = live
        .config
        .join("operator-pi/turns")
        .join(turn_two.identity.turn.0.to_string())
        .join("session.jsonl");
    let checkpoint_bytes_before = std::fs::read(&checkpoint_path).unwrap();

    // 1. Stop mid-summarization ("hold") -> Interrupted, pre-switch branch & checkpoint preserved!
    let ready_file = live.root.path().join("tree-summary-ready");
    scenario
        .tree_summary_mode("hold")
        .set("tree_summary_ready_file", ready_file.display().to_string());
    fake.clear_log();
    fake.script(&scenario);

    let Response::Operator(OperatorResponse::TreeNavigated(hold_nav)) =
        client.exchange(Request::Operator(OperatorRequest::NavigateTree {
            conversation: opened.id,
            expected_run: after_two.conversation.run,
            target_entry_id: turn_two_user_id.clone(),
            summarize: Some(OperatorBranchSummaryRequest { instructions: None }),
        }))
    else {
        panic!("expected TreeNavigated");
    };
    let hold_turn = hold_nav.submitted.expect("submitted hold turn");
    let deadline = std::time::Instant::now() + harness::BUDGET;
    while !ready_file.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "tree summary never reached hold"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    client.stop_turn(hold_turn.identity);
    let after_stop = client.wait_stopped(opened.id);
    assert_eq!(
        after_stop
            .conversation
            .current_turn
            .as_ref()
            .map(|t| (t.identity, t.state)),
        Some((hold_turn.identity, OperatorTurnState::Interrupted))
    );
    assert_eq!(fake.events("tree_summary_aborted").len(), 1);
    assert_eq!(
        std::fs::read(&checkpoint_path).unwrap(),
        checkpoint_bytes_before
    );
    let Response::Operator(OperatorResponse::Tree(tree_after_stop)) =
        client.exchange(Request::Operator(OperatorRequest::Tree {
            conversation: opened.id,
        }))
    else {
        panic!("expected Tree after stop");
    };
    assert_eq!(
        tree_after_stop.current_leaf_id.as_deref(),
        Some(turn_two_assistant_id.as_str())
    );
    assert!(harness::has_assistant(&after_stop, "Branch A answer."));

    // 2. Provider error ("error") and corrupt session ("corrupt_session") -> Error, checkpoint & leaf preserved!
    let mut current_conv = after_stop.conversation;
    for mode in ["error", "corrupt_session"] {
        scenario.tree_summary_mode(mode);
        fake.script(&scenario);
        let Response::Operator(OperatorResponse::TreeNavigated(err_nav)) =
            client.exchange(Request::Operator(OperatorRequest::NavigateTree {
                conversation: opened.id,
                expected_run: current_conv.run,
                target_entry_id: turn_two_user_id.clone(),
                summarize: Some(OperatorBranchSummaryRequest { instructions: None }),
            }))
        else {
            panic!("expected TreeNavigated for {mode}");
        };
        let err_turn = err_nav.submitted.expect("submitted turn");
        let after_err = client.wait_stopped(opened.id);
        assert_eq!(
            after_err
                .conversation
                .current_turn
                .as_ref()
                .map(|t| (t.identity, t.state)),
            Some((err_turn.identity, OperatorTurnState::Error))
        );
        assert_eq!(
            std::fs::read(&checkpoint_path).unwrap(),
            checkpoint_bytes_before,
            "checkpoint corrupted after {mode}"
        );
        let Response::Operator(OperatorResponse::Tree(tree_after_err)) =
            client.exchange(Request::Operator(OperatorRequest::Tree {
                conversation: opened.id,
            }))
        else {
            panic!("expected Tree after {mode}");
        };
        assert_eq!(
            tree_after_err.current_leaf_id.as_deref(),
            Some(turn_two_assistant_id.as_str())
        );
        current_conv = after_err.conversation;
    }

    // Switching to another branch via `No summary` must NOT leak Branch A's
    // interrupted/failed BranchSummary turns into `Read`!
    let turn_one_assistant_id = tree_before
        .entries
        .iter()
        .find(|e| e.preview == "Root answer.")
        .unwrap()
        .id
        .clone();
    let Response::Operator(OperatorResponse::TreeNavigated(_switched_root)) =
        client.exchange(Request::Operator(OperatorRequest::NavigateTree {
            conversation: opened.id,
            expected_run: current_conv.run,
            target_entry_id: turn_one_assistant_id,
            summarize: None,
        }))
    else {
        panic!("expected TreeNavigated to root");
    };
    let root_history = client.read(opened.id.0, 0, 100);
    assert!(
        !root_history
            .messages
            .iter()
            .any(|m| matches!(m.content, OperatorMessageContent::BranchSummary { .. })),
        "interrupted/failed BranchSummary from Branch A leaked onto root branch: {root_history:#?}"
    );
}

#[test]
fn session_info_reports_builtin_pi_context_window_and_branched_epoch_tool_counts() {
    use ovrcr::protocol::{OperatorRequest, OperatorResponse};

    let mut scenario = Scenario::new();
    scenario.set("context_window", json!(128_000));
    scenario.set("record_tool_history", json!(true));
    scenario.set(
        "assistant_usage",
        json!({
            "input": 4_000,
            "output": 500,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 4_500,
            "cost": { "total": 0.01 }
        }),
    );
    scenario.steps(vec![Step::assistant("Root answer."), Step::Settle]);
    let (live, fake, mut client) = worker_fixture(&scenario);
    assert!(
        !live.config.join("operator-pi/models.json").exists(),
        "built-in pi models do not write operator-pi/models.json"
    );
    let opened = client.open();

    // Turn 1: root
    let _turn_one = client.submit_turn(&opened, "root prompt");
    let after_one = client.wait_stopped(opened.id);

    // Turn 2: Branch A with 1 tool call + 1 tool result
    scenario.steps(vec![
        Step::Tool {
            id: "call-1".into(),
            name: "read".into(),
            input: json!({ "path": "README.md" }),
            output: "readme contents".into(),
            status: "succeeded",
            truncated: false,
            marker: None,
        },
        Step::assistant("Branch A tool answer."),
        Step::Settle,
    ]);
    fake.script(&scenario);
    let _turn_two = client.submit_turn(&after_one.conversation, "branch A with tool");
    let after_two = client.wait_stopped(opened.id);

    let Response::Operator(OperatorResponse::SessionInfo(info_branch_a)) =
        client.exchange(Request::Operator(OperatorRequest::SessionInfo {
            conversation: opened.id,
        }))
    else {
        panic!("expected SessionInfo on Branch A");
    };
    assert_eq!(info_branch_a.tool_calls, 1);
    assert_eq!(info_branch_a.tool_results, 1);
    assert_eq!(info_branch_a.epoch_tool_calls, 1);
    assert_eq!(info_branch_a.epoch_tool_results, 1);

    let Response::Operator(OperatorResponse::Tree(tree)) =
        client.exchange(Request::Operator(OperatorRequest::Tree {
            conversation: opened.id,
        }))
    else {
        panic!("expected Tree");
    };
    let branch_a_user_id = tree
        .entries
        .iter()
        .find(|e| e.preview == "branch A with tool")
        .unwrap()
        .id
        .clone();

    // Rewind to `branch_a_user_id` (`No summary`) and submit Turn 3 (Branch B without tools).
    let Response::Operator(OperatorResponse::TreeNavigated(rewound)) =
        client.exchange(Request::Operator(OperatorRequest::NavigateTree {
            conversation: opened.id,
            expected_run: after_two.conversation.run,
            target_entry_id: branch_a_user_id,
            summarize: None,
        }))
    else {
        panic!("expected TreeNavigated");
    };
    scenario.steps(vec![
        Step::assistant("Branch B plain answer."),
        Step::Settle,
    ]);
    fake.script(&scenario);
    let _turn_three = client.submit_turn(&rewound.conversation, "branch B without tool");
    client.wait_stopped(opened.id);

    let Response::Operator(OperatorResponse::SessionInfo(info)) =
        client.exchange(Request::Operator(OperatorRequest::SessionInfo {
            conversation: opened.id,
        }))
    else {
        panic!("expected SessionInfo");
    };
    assert_eq!(
        info.context_window.capacity_tokens,
        Some(128_000),
        "built-in pi contextWindow must populate SessionInfo capacity without models.json"
    );
    assert_eq!(info.context_window.used_tokens, Some(4_500));
    assert_eq!(info.tool_calls, 0);
    assert_eq!(info.tool_results, 0);
    assert_eq!(info.epoch_tool_calls, 1);
    assert_eq!(info.epoch_tool_results, 1);
}

#[test]
fn operator_auth_cli_manages_claude_gemini_deepseek_credentials_privately() {
    use std::io::Write;
    use std::process::Stdio;

    let live = Live::idle();
    let anthropic_sentinel = "sk-ant-FIXTURE-SENTINEL-claude-91c2";
    let gemini_cmd = "op read op://Personal/Gemini/api-key";
    let deepseek_sentinel = "sk-ds-FIXTURE-SENTINEL-deepseek-44b8";
    let missing_pi = live.root.path().join("nonexistent-pi");

    // 1. `--from-env` with alias `claude` -> `anthropic`, mode 0600, zero secret leakage.
    let claude_out = live
        .command()
        .args(["operator", "auth", "set", "claude", "--from-env"])
        .env("ANTHROPIC_API_KEY", anthropic_sentinel)
        .env("OVRCR_PI_EXECUTABLE", &missing_pi)
        .output()
        .unwrap();
    assert!(
        claude_out.status.success(),
        "claude auth set failed: {}",
        String::from_utf8_lossy(&claude_out.stderr)
    );
    let claude_stdout = String::from_utf8_lossy(&claude_out.stdout);
    let claude_stderr = String::from_utf8_lossy(&claude_out.stderr);
    assert!(
        !claude_stdout.contains(anthropic_sentinel) && !claude_stderr.contains(anthropic_sentinel),
        "secret sentinel must never appear in stdout/stderr"
    );
    let auth_path = live.config.join("operator-pi/auth.json");
    let meta = std::fs::symlink_metadata(&auth_path).unwrap();
    assert_eq!(meta.mode() & 0o777, 0o600, "auth.json must be mode 0600");

    // 2. `--command` with alias `gemini` -> `google`, preserves `anthropic`, rejects overwrite without `--force`.
    let gemini_out = live
        .command()
        .args([
            "--json",
            "operator",
            "auth",
            "set",
            "gemini",
            "--command",
            gemini_cmd,
        ])
        .env("OVRCR_PI_EXECUTABLE", &missing_pi)
        .output()
        .unwrap();
    assert!(
        gemini_out.status.success(),
        "gemini auth set failed: {}",
        String::from_utf8_lossy(&gemini_out.stderr)
    );
    let gemini_json: Value = serde_json::from_slice(&gemini_out.stdout).unwrap();
    assert_eq!(gemini_json["provider"], "google");
    assert_eq!(gemini_json["kind"], "command");

    let blocked_overwrite = live
        .command()
        .args([
            "operator",
            "auth",
            "set",
            "google",
            "--command",
            "op read op://Other/Key",
        ])
        .env("OVRCR_PI_EXECUTABLE", &missing_pi)
        .output()
        .unwrap();
    assert!(
        !blocked_overwrite.status.success(),
        "overwrite without --force must fail"
    );

    let forced_overwrite = live
        .command()
        .args([
            "operator",
            "auth",
            "set",
            "google",
            "--force",
            "--command",
            "op read op://Work/Gemini/key",
        ])
        .env("OVRCR_PI_EXECUTABLE", &missing_pi)
        .output()
        .unwrap();
    assert!(
        forced_overwrite.status.success(),
        "--force overwrite failed: {}",
        String::from_utf8_lossy(&forced_overwrite.stderr)
    );

    // 3. Piped stdin for `deepseek`, never printing the secret sentinel.
    let mut ds_child = live
        .command()
        .args(["operator", "auth", "set", "deepseek"])
        .env("OVRCR_PI_EXECUTABLE", &missing_pi)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    ds_child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("{deepseek_sentinel}\n").as_bytes())
        .unwrap();
    let ds_out = ds_child.wait_with_output().unwrap();
    assert!(
        ds_out.status.success(),
        "piped stdin auth set failed: {}",
        String::from_utf8_lossy(&ds_out.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&ds_out.stdout).contains(deepseek_sentinel)
            && !String::from_utf8_lossy(&ds_out.stderr).contains(deepseek_sentinel)
    );

    // 4. `auth status --json` and plain text report kinds cleanly with zero secrets.
    let status_json = live
        .command()
        .args(["--json", "operator", "auth", "status"])
        .output()
        .unwrap();
    assert!(status_json.status.success());
    let status_text = String::from_utf8_lossy(&status_json.stdout);
    assert!(
        !status_text.contains(anthropic_sentinel)
            && !status_text.contains(deepseek_sentinel)
            && !status_text.contains("op://Work/Gemini/key")
    );
    let decoded: Value = serde_json::from_slice(&status_json.stdout).unwrap();
    let providers = decoded["providers"].as_array().unwrap();
    assert!(providers.iter().any(|p| p["provider"] == "anthropic"
        && p["configured"] == true
        && p["kind"] == "api_key"));
    assert!(
        providers.iter().any(|p| p["provider"] == "google"
            && p["configured"] == true
            && p["kind"] == "command")
    );
    assert!(
        providers.iter().any(|p| p["provider"] == "deepseek"
            && p["configured"] == true
            && p["kind"] == "api_key")
    );
    assert!(
        providers
            .iter()
            .any(|p| p["provider"] == "openai" && p["configured"] == false)
    );

    let plain_status = live
        .command()
        .args(["operator", "auth", "status"])
        .output()
        .unwrap();
    assert!(plain_status.status.success());
    let plain_str = String::from_utf8_lossy(&plain_status.stdout);
    assert!(
        plain_str.contains("anthropic")
            && plain_str.contains("configured (api_key)")
            && plain_str.contains("google")
            && plain_str.contains("configured (command)")
            && plain_str.contains("openai")
            && plain_str.contains("not configured"),
        "unexpected plain status output:\n{plain_str}"
    );

    // 5. `remove` removes only the target entry, keeps siblings, is idempotent on absent entries,
    //    and rejects invalid empty provider names.
    let rm = live
        .command()
        .args(["operator", "auth", "remove", "claude"])
        .output()
        .unwrap();
    assert!(rm.status.success());
    let stored: Value = serde_json::from_slice(&std::fs::read(&auth_path).unwrap()).unwrap();
    assert!(stored.get("anthropic").is_none());
    assert_eq!(stored["google"]["key"], "!op read op://Work/Gemini/key");
    assert_eq!(stored["deepseek"]["key"], deepseek_sentinel);

    let rm_again = live
        .command()
        .args(["--json", "operator", "auth", "remove", "claude"])
        .output()
        .unwrap();
    assert!(rm_again.status.success());
    let rm_json: Value = serde_json::from_slice(&rm_again.stdout).unwrap();
    assert_eq!(rm_json["provider"], "anthropic");
    assert_eq!(rm_json["removed"], false);

    let rm_invalid = live
        .command()
        .args(["operator", "auth", "remove", ""])
        .output()
        .unwrap();
    assert!(!rm_invalid.status.success());
}

#[test]
fn anthropic_and_google_models_discover_and_run_turns_with_clean_env() {
    use std::ffi::OsStr;

    let mut scenario = Scenario::new();
    scenario
        .models(vec![
            ("anthropic", "claude-sonnet-4-6", "Claude Sonnet 4.6"),
            ("google", "gemini-2.5-pro", "Gemini 2.5 Pro"),
        ])
        .default_model("anthropic", "claude-sonnet-4-6")
        .prompt_steps(vec![
            vec![Step::assistant("Reply from Claude API."), Step::Settle],
            vec![Step::assistant("Reply from Gemini API."), Step::Settle],
        ]);

    let live = Live::idle().bounded();
    let fake = FakePi::install(&live.config, live.root.path());
    fake.script(&scenario);

    // Verify `ovrcr operator models --json` discovers both Claude and Gemini models.
    let listed = live
        .command()
        .args(["operator", "models", "--json"])
        .env("OVRCR_PI_EXECUTABLE", &fake.wrapper)
        .env("GOOGLE_API_KEY", "sk-google-sentinel-must-not-leak")
        .env("GEMINI_API_KEY", "sk-gemini-sentinel-must-not-leak")
        .output()
        .unwrap();
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let listed_json: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(
        listed_json,
        json!({
            "models": [
                {"provider": "anthropic", "id": "claude-sonnet-4-6", "name": "Claude Sonnet 4.6"},
                {"provider": "google", "id": "gemini-2.5-pro", "name": "Gemini 2.5 Pro"}
            ]
        })
    );

    // Start server with GOOGLE_API_KEY and GEMINI_API_KEY set in parent env; both turns run cleanly.
    live.start_binary_env(&[
        fake_pi::executable_env(&fake),
        ("GOOGLE_API_KEY", OsStr::new("sk-google-fixture-sentinel")),
        ("GEMINI_API_KEY", OsStr::new("sk-gemini-fixture-sentinel")),
    ]);
    let mut client = OperatorClient::connect(&live);

    assert_eq!(
        client.exchange(Request::SetSetting {
            path: "operator.model".into(),
            value: Some("\"anthropic/claude-sonnet-4-6\"".into()),
        }),
        Response::Ok
    );
    let opened = client.open();
    client.submit_turn(&opened, "hello claude");
    let turn1 = client.wait_stopped(opened.id);
    assert_eq!(
        turn1.conversation.model.as_ref().unwrap().provider,
        "anthropic"
    );
    assert_eq!(
        turn1.conversation.model.as_ref().unwrap().id,
        "claude-sonnet-4-6"
    );

    assert_eq!(
        client.exchange(Request::SetSetting {
            path: "operator.model".into(),
            value: Some("\"google/gemini-2.5-pro\"".into()),
        }),
        Response::Ok
    );
    client.submit_turn(&turn1.conversation, "hello gemini");
    let turn2 = client.wait_stopped(opened.id);
    assert_eq!(
        turn2.conversation.model.as_ref().unwrap().provider,
        "google"
    );
    assert_eq!(
        turn2.conversation.model.as_ref().unwrap().id,
        "gemini-2.5-pro"
    );
}
