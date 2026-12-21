//! The blocking permission and question cards a background run raises: a
//! `harness-event` ask lands on the named card and the card's controls send the
//! matching door reply. Nothing is auto-answered.

use gpui::prelude::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use warp_station::net::{NetCommand, UiEvent};
use warp_station::store::Store;
use warp_station::ui::window::MainWindow;

fn scratch_home() {
    static HOME: std::sync::Once = std::sync::Once::new();
    HOME.call_once(|| {
        let home = std::env::temp_dir().join(format!(
            "warp-station-approval-probe-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(home.join(".warp")).expect("scratch home");
        // SAFETY: process-global env; every probe in this binary sets it once
        // before building a Store.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
        }
    });
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} missing"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
}

#[gpui::test]
fn permission_and_question_cards_render_and_reply(cx: &mut TestAppContext) {
    scratch_home();
    cx.update(gpui_kit::init);
    cx.update(warp_station::theme::apply_kit_theme);

    let (net_tx, net_rx) = async_channel::unbounded();
    let store = cx.new(|cx| Store::new(cx, net_tx));
    let store_handle = store.clone();
    let (_window, cx) =
        cx.add_window_view(|window, cx| MainWindow::new(store_handle.clone(), window, cx));
    draw(cx);

    let permission = serde_json::json!({
        "event": "harness-event",
        "harness": "opencode",
        "session": "ses-hidden",
        "type": "permission-asked",
        "data": {
            "id": "p1",
            "action": "edit",
            "resources": ["a.rs"],
            "message": "allow the edit?",
        },
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WandApproval {
                wand_id: "wand-ask".into(),
                harness: "opencode".into(),
                session: "ses-hidden".into(),
                request: permission,
            },
            cx,
        );
    });
    draw(cx);

    assert!(
        cx.debug_bounds("wand-approval").is_some(),
        "the permission ask draws its named approval card"
    );
    assert!(
        cx.debug_bounds("wand-approval-once").is_some(),
        "the permission card offers an explicit reply"
    );
    click(cx, "wand-approval-once");
    let reply = loop {
        match net_rx.try_recv() {
            Ok(NetCommand::ReplyWandPermission {
                harness,
                session,
                request,
                decision,
            }) => break (harness, session, request, decision),
            Ok(_) => continue,
            Err(_) => panic!("Allow once must send the permission reply"),
        }
    };
    assert_eq!(
        reply,
        (
            "opencode".to_string(),
            "ses-hidden".to_string(),
            "p1".to_string(),
            "once".to_string(),
        )
    );
    assert!(
        cx.read_entity(&store, |s, _| s.wand_approval.is_none()),
        "a card reply clears the blocking card"
    );

    let question = serde_json::json!({
        "event": "harness-event",
        "harness": "opencode",
        "session": "ses-hidden",
        "type": "question-asked",
        "data": {
            "id": "q1",
            "title": "Proceed?",
            "fields": [{
                "id": "answer",
                "title": "Answer",
                "kind": "text",
                "required": true,
            }],
        },
    });
    cx.update_entity(&store, |s: &mut Store, cx| {
        s.on_net_event(
            UiEvent::WandApproval {
                wand_id: "wand-ask".into(),
                harness: "opencode".into(),
                session: "ses-hidden".into(),
                request: question,
            },
            cx,
        );
    });
    draw(cx);

    assert!(
        cx.debug_bounds("wand-form").is_some(),
        "the question ask draws its named form card"
    );
    assert!(
        cx.debug_bounds("wand-form-submit").is_some(),
        "the question card offers an explicit reply"
    );
    click(cx, "wand-form-submit");
    let reply = loop {
        match net_rx.try_recv() {
            Ok(NetCommand::ReplyWandForm {
                harness,
                session,
                form,
                values,
            }) => break (harness, session, form, values),
            Ok(_) => continue,
            Err(_) => panic!("Submit must send the form reply"),
        }
    };
    assert_eq!(reply.0, "opencode");
    assert_eq!(reply.1, "ses-hidden");
    assert_eq!(reply.2, "q1");
    assert!(
        reply.3.contains_key("answer"),
        "the form reply carries the field values: {:?}",
        reply.3
    );
    assert!(
        cx.read_entity(&store, |s, _| s.wand_approval.is_none()),
        "a submitted form clears the blocking card"
    );
}
