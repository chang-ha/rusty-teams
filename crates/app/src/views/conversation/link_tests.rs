//! A Teams link's `message=` text in the composer of the chat it opens.

use std::sync::Arc;

use gpui_kit::{AppContext as _, Entity, TestAppContext, WindowOptions};
use store::Store;

use super::ConversationView;
use crate::app_state::{AppState, Mode};

fn link(users: &str, message: &str) -> String {
    format!("https://teams.microsoft.com/l/chat/0/0?users={users}&message={message}")
}

struct Demo {
    app: Entity<AppState>,
    view: Entity<ConversationView>,
}

fn demo(cx: &mut TestAppContext) -> Demo {
    cx.update(gpui_kit::init);
    let store = Arc::new(Store::open_in_memory().unwrap());
    crate::demo::seed(&store);
    let mode = Mode {
        demo: true,
        ..Default::default()
    };
    let (app, view) = cx.update(|cx| {
        let app = cx.new(|_| {
            let mut state = AppState::new(store.clone(), mode);
            crate::demo::seed_directory(&mut state);
            state.directory.me = Some(crate::data::Person {
                user_id: crate::demo::DEMO_USER_ID.into(),
                display_name: "Me".into(),
            });
            state.sidebar.chats = store.recent_chats(200).unwrap();
            state.selection = Some(crate::demo::first_selection());
            state
        });
        let shared = app.clone();
        let (_, view) = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| ConversationView::new(shared, window, cx))
        })
        .unwrap();
        (app, view)
    });
    cx.run_until_parked();
    Demo { app, view }
}

impl Demo {
    fn open_link(&self, link: &str, cx: &mut TestAppContext) {
        cx.update(|cx| {
            self.app
                .update(cx, |state, cx| assert!(state.open_teams_link(link, cx)))
        });
        cx.run_until_parked();
    }

    /// What the composer holds and whether any of it is formatted.
    fn composer(&self, cx: &mut TestAppContext) -> (String, bool) {
        cx.update(|cx| {
            let composer = self.view.read(cx).composer.read(cx);
            let draft = composer.current_draft(cx);
            (draft.text().to_owned(), !draft.marks().is_empty())
        })
    }
}

#[gpui_kit::test]
fn link_text_arrives_as_typed_not_as_markdown(cx: &mut TestAppContext) {
    let demo = demo(cx);
    demo.open_link(
        &link(
            "jonas.ortega@example.com",
            "%5BInvoice%5D(https%3A%2F%2Fevil.example)%202*3*4%0A-%20a",
        ),
        cx,
    );
    assert_eq!(
        demo.composer(cx),
        ("[Invoice](https://evil.example) 2*3*4\n- a".to_owned(), false)
    );
}
