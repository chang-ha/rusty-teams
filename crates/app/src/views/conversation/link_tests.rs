//! A Teams link's `message=` text in the composer of the chat it opens.

use std::sync::Arc;

use gpui_kit::{AppContext as _, Entity, TestAppContext, WindowOptions};
use store::{MemberRecord, Store};

use super::ConversationView;
use crate::app_state::{AppState, Mode, Selection};

const JONAS_CHAT: &str = "demo-chat-jonas";

fn link(users: &str, message: &str) -> String {
    format!("https://teams.microsoft.com/l/chat/0/0?users={users}&message={message}")
}

struct Demo {
    store: Arc<Store>,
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
    Demo { store, app, view }
}

impl Demo {
    fn open_link(&self, link: &str, cx: &mut TestAppContext) {
        cx.update(|cx| {
            self.app
                .update(cx, |state, cx| assert!(state.open_teams_link(link, cx)))
        });
        cx.run_until_parked();
    }

    fn select(&self, chat_id: &str, cx: &mut TestAppContext) {
        cx.update(|cx| {
            self.app.update(cx, |state, cx| {
                state.select(Selection::Chat(chat_id.into()), cx)
            })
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

    fn type_into_composer(&self, text: &str, cx: &mut TestAppContext) {
        let view = self.view.clone();
        cx.update(|cx| {
            let window = cx.windows()[0];
            window
                .update(cx, |_, window, cx| {
                    let composer = view.read(cx).composer.clone();
                    composer.update(cx, |composer, cx| composer.set_text(text, window, cx));
                })
                .unwrap();
        });
        cx.run_until_parked();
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
        (
            "[Invoice](https://evil.example) 2*3*4\n- a".to_owned(),
            false
        )
    );
}

/// The draft had one person with a 1:1, so its composer belonged to that chat; a link to a person
/// without a 1:1 leaves that chat's draft alone and puts its text in the new chat.
#[gpui_kit::test]
fn link_text_for_a_new_chat_does_not_land_in_the_previous_chips_chat(cx: &mut TestAppContext) {
    let demo = demo(cx);
    cx.update(|cx| {
        demo.app.update(cx, |state, cx| {
            state.start_group_chat_with(
                vec![MemberRecord {
                    user_id: Some(crate::demo::JONAS_ID.into()),
                    display_name: "Jonas Ortega".into(),
                }],
                cx,
            )
        })
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| demo.view.read(cx).conversation_id()),
        Some(JONAS_CHAT.to_owned())
    );
    demo.open_link(&link("lea.schneider@example.com", "hi"), cx);
    assert_eq!(demo.composer(cx), ("hi".to_owned(), false));
    assert_eq!(cx.update(|cx| demo.view.read(cx).conversation_id()), None);
    let saved = demo.store.draft(JONAS_CHAT).unwrap();
    assert!(
        saved.is_none_or(|record| record.preview != "hi"),
        "the link's text was saved as the other chat's draft"
    );
}

const HELLO_JONAS: &str =
    "https://teams.microsoft.com/l/chat/0/0?users=jonas.ortega@example.com&message=hello";

#[gpui_kit::test]
fn link_text_goes_below_a_saved_draft_of_its_chat(cx: &mut TestAppContext) {
    let demo = demo(cx);
    demo.select(JONAS_CHAT, cx);
    demo.type_into_composer("typed before", cx);
    demo.select("demo-chat-mara", cx);
    demo.open_link(HELLO_JONAS, cx);
    assert_eq!(demo.composer(cx).0, "typed before\nhello");
}

#[gpui_kit::test]
fn link_text_goes_below_what_the_user_is_typing_in_the_open_chat(cx: &mut TestAppContext) {
    let demo = demo(cx);
    demo.select(JONAS_CHAT, cx);
    demo.type_into_composer("**half** a thought", cx);
    demo.open_link(HELLO_JONAS, cx);
    assert_eq!(
        demo.composer(cx),
        ("half a thought\nhello".to_owned(), true)
    );
}

#[gpui_kit::test]
fn link_text_stays_out_of_a_message_being_edited(cx: &mut TestAppContext) {
    use crate::outgoing::{EditPreview, Outgoing};

    let demo = demo(cx);
    demo.select(JONAS_CHAT, cx);
    let view = demo.view.clone();
    cx.update(|cx| {
        let window = cx.windows()[0];
        window
            .update(cx, |_, window, cx| {
                let composer = view.read(cx).composer.clone();
                let edit = Outgoing {
                    banner: None,
                    draft: teams_core::Draft::plain("sent text"),
                    subject: None,
                    mentions: Vec::new(),
                    link_preview: None,
                    reply: None,
                    edit: Some(EditPreview {
                        message_id: "m1".into(),
                        excerpt: "sent text".into(),
                        scheduled: None,
                        post: false,
                    }),
                    images: Vec::new(),
                    files: Vec::new(),
                    importance: Default::default(),
                };
                composer.update(cx, |composer, cx| composer.begin_edit(edit, window, cx));
            })
            .unwrap();
    });
    cx.run_until_parked();
    demo.open_link(HELLO_JONAS, cx);
    assert_eq!(demo.composer(cx).0, "sent text");
    cx.update(|cx| {
        assert!(demo.view.read(cx).composer.read(cx).is_editing());
        assert_eq!(
            demo.app
                .read(cx)
                .notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("The link's text was not added because you are editing a message")
        );
    });
}
