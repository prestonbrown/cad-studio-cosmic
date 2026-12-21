//! An ACP agent driven through `Bridge::launch`: the agent's permission
//! question reaches the app layer as an event, and the answer sent through
//! the bridge reaches the agent. The agent is the scripted fake
//! (fixtures/fake-agent/fake_acp.py); no real agent or account is used.

use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

use app::bridge::{Bridge, Message};
use cosmic::iced::futures::StreamExt;
use engine::agent::session::{EngineEvent, TurnOutcome};
use engine::settings::Settings;

static REGISTRY: Once = Once::new();

fn fake() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/fake-agent/fake_acp.py")
}

async fn run_with_answer(answer: &str) -> Vec<EngineEvent> {
    REGISTRY.call_once(|| {
        // SAFETY: set once before any test spawns a child.
        unsafe {
            // A scripted claude in place of the real one: the bridge then
            // keeps the settings it was given instead of re-reading the
            // developer's settings file, and a turn that ever ran the
            // claude engine would run the fake, never a real agent.
            std::env::set_var(
                "CAD_TEST_CLAUDE",
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../fixtures/fake-agent/fake_claude.py"),
            );
            std::env::set_var(
                "CAD_STUDIO_RUNNING_PROCESSES",
                std::env::temp_dir().join(format!("bridge-acp-registry-{}", std::process::id())),
            );
        }
    });
    let root = std::env::temp_dir().join(format!("cad-bridge-acp-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("output")).unwrap();
    let settings = Settings {
        agent_engine: "acp".into(),
        acp_agent: "custom".into(),
        acp_command: Some(format!("python3 {} permission", fake().display())),
        ..Settings::default()
    };
    let (bridge, mut messages) = Bridge::launch(settings, root);
    bridge.mark_python_ready_for_test();
    bridge.enqueue("make a box".into(), Vec::new()).unwrap();
    let mut events = Vec::new();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), messages.next())
            .await
            .expect("timed out")
            .expect("stream open");
        if let Message::Event(event) = message {
            if let EngineEvent::PermissionRequested(request) = &event {
                bridge.answer_permission(request.request_id.clone(), Some(answer.to_string()));
            }
            let done = matches!(event, EngineEvent::TurnFinished(_));
            events.push(event);
            if done {
                return events;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_users_answer_through_the_bridge_reaches_the_agent() {
    let events = run_with_answer("allow-once").await;
    assert!(events.contains(&EngineEvent::TextConfirmed {
        text: "permission: allow-once".into()
    }));
    assert!(matches!(
        events.last(),
        Some(EngineEvent::TurnFinished(TurnOutcome::Success { .. }))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_through_the_bridge_reaches_the_agent_as_a_refusal() {
    let events = run_with_answer("reject-once").await;
    assert!(events.contains(&EngineEvent::TextConfirmed {
        text: "permission: reject-once".into()
    }));
}
