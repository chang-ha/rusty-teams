use std::time::Instant;

use app_base::orgs::Orgs;
use calling::{CallCommand, DeviceChoice, MuteCommand, ShareKind};
use gpui_kit::*;
use serde_json::json;
use teams_core::TeamsLink;

use super::join::JoinMode;
use crate::app_state::AppState;

pub use app_base::start_flags::{ADMIT_ALL_FLAG, CALL_FLAG, HANG_UP_FLAG, JOIN_FLAG, UNMUTE_FLAG};
const JOIN_COMMAND: &str = "join ";
const HANG_UP_COMMAND: &str = "hang-up";
const ADMIT_ALL_COMMAND: &str = "admit-all";
const UNMUTE_COMMAND: &str = "unmute";
const MUTE_COMMAND: &str = "mute";
const CAMERA_ON_COMMAND: &str = "camera on";
const CAMERA_OFF_COMMAND: &str = "camera off";
const SHARE_SOURCES_COMMAND: &str = "share-sources";
const SHARE_COMMAND: &str = "share";
const STOP_SHARE_COMMAND: &str = "stop-share";
const STATS_COMMAND: &str = "stats ";
const INPUT_COMMAND: &str = "input ";
const ECHO_COMMAND: &str = "echo";
const HOLD_COMMAND: &str = "hold";
const RESUME_COMMAND: &str = "resume";
const OPEN_LINK_COMMAND: &str = "open-link ";
/// How long a Teams link waits for its conversation to sync, or a new-chat link for the app to be
/// ready, before it is dropped.
const LINK_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
const NEW_CHAT_LINK_FAILED_NOTICE: &str = "Could not open that new chat link";
const DEFAULT_DEVICE: &str = "default";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteCommand {
    Join(String),
    HangUp,
    AdmitAll,
    Unmute,
    Mute,
    Camera(bool),
    RefreshShareSources,
    ShareScreen,
    StopShare,
    Stats(String),
    Input(String),
    EchoCall,
    Hold(bool),
    /// A Teams link to open in the app (`--open-link` of a second process).
    OpenLink(String),
}

impl RemoteCommand {
    pub fn encode(&self) -> String {
        match self {
            RemoteCommand::Join(link) => format!("{JOIN_COMMAND}{link}"),
            RemoteCommand::HangUp => HANG_UP_COMMAND.to_owned(),
            RemoteCommand::AdmitAll => ADMIT_ALL_COMMAND.to_owned(),
            RemoteCommand::Unmute => UNMUTE_COMMAND.to_owned(),
            RemoteCommand::Mute => MUTE_COMMAND.to_owned(),
            RemoteCommand::Camera(true) => CAMERA_ON_COMMAND.to_owned(),
            RemoteCommand::Camera(false) => CAMERA_OFF_COMMAND.to_owned(),
            RemoteCommand::RefreshShareSources => SHARE_SOURCES_COMMAND.to_owned(),
            RemoteCommand::ShareScreen => SHARE_COMMAND.to_owned(),
            RemoteCommand::StopShare => STOP_SHARE_COMMAND.to_owned(),
            RemoteCommand::Stats(path) => format!("{STATS_COMMAND}{path}"),
            RemoteCommand::Input(name) => format!("{INPUT_COMMAND}{name}"),
            RemoteCommand::EchoCall => ECHO_COMMAND.to_owned(),
            RemoteCommand::Hold(true) => HOLD_COMMAND.to_owned(),
            RemoteCommand::Hold(false) => RESUME_COMMAND.to_owned(),
            RemoteCommand::OpenLink(link) => format!("{OPEN_LINK_COMMAND}{link}"),
        }
    }

    pub fn decode(text: &str) -> Option<RemoteCommand> {
        match text {
            HANG_UP_COMMAND => return Some(RemoteCommand::HangUp),
            ADMIT_ALL_COMMAND => return Some(RemoteCommand::AdmitAll),
            UNMUTE_COMMAND => return Some(RemoteCommand::Unmute),
            MUTE_COMMAND => return Some(RemoteCommand::Mute),
            CAMERA_ON_COMMAND => return Some(RemoteCommand::Camera(true)),
            CAMERA_OFF_COMMAND => return Some(RemoteCommand::Camera(false)),
            SHARE_SOURCES_COMMAND => return Some(RemoteCommand::RefreshShareSources),
            SHARE_COMMAND => return Some(RemoteCommand::ShareScreen),
            STOP_SHARE_COMMAND => return Some(RemoteCommand::StopShare),
            ECHO_COMMAND => return Some(RemoteCommand::EchoCall),
            HOLD_COMMAND => return Some(RemoteCommand::Hold(true)),
            RESUME_COMMAND => return Some(RemoteCommand::Hold(false)),
            _ => {}
        }
        if let Some(name) = text.strip_prefix(INPUT_COMMAND).map(str::trim) {
            return (!name.is_empty()).then(|| RemoteCommand::Input(name.to_owned()));
        }
        if let Some(link) = text.strip_prefix(OPEN_LINK_COMMAND).map(str::trim) {
            return (!link.is_empty()).then(|| RemoteCommand::OpenLink(link.to_owned()));
        }
        if let Some(path) = text.strip_prefix(STATS_COMMAND).map(str::trim) {
            return (!path.is_empty()).then(|| RemoteCommand::Stats(path.to_owned()));
        }
        let link = text.strip_prefix(JOIN_COMMAND)?.trim();
        (!link.is_empty()).then(|| RemoteCommand::Join(link.to_owned()))
    }
}

/// A Teams link waiting for its conversation to sync. `link` is kept as given, so a restart passes
/// it on unchanged.
#[derive(Debug, Clone)]
pub struct PendingLink {
    pub link: String,
    pub target: TeamsLink,
    pub since: Instant,
    /// `link_generation` when the link was opened; a newer link makes it stale.
    pub generation: u64,
}

/// What the user sees when a Teams link does not open: `None` for a link the app cannot read, else
/// the target whose conversation never synced. A channel or team link names its org; when that is
/// another org of the account, the notice says to switch there.
fn link_failure_notice(target: Option<&TeamsLink>, orgs: &Orgs) -> String {
    let Some(target) = target else {
        return app_base::ui_locale::tr("conversation.notice.link_unreadable");
    };
    if let TeamsLink::NewChat { .. } = target {
        return NEW_CHAT_LINK_FAILED_NOTICE.to_owned();
    }
    let message = matches!(target, TeamsLink::Message(_));
    let other_org = target.tenant_id().and_then(|tenant_id| {
        orgs.list
            .iter()
            .find(|org| org.id.eq_ignore_ascii_case(tenant_id) && !orgs.is_active(org))
    });
    match (other_org, message) {
        (Some(org), true) => app_base::ui_locale::tr_with(
            "conversation.notice.link_other_org",
            &[("name", org.name.as_str())],
        ),
        (Some(org), false) => app_base::ui_locale::tr_with(
            "conversation.notice.conversation_other_org",
            &[("name", org.name.as_str())],
        ),
        (None, true) => app_base::ui_locale::tr("conversation.notice.message_not_found"),
        (None, false) => app_base::ui_locale::tr("conversation.notice.conversation_not_found"),
    }
}

/// Opens a Teams link through the app state global; `false` when it is not a link the app opens.
pub fn open_teams_link_in_app(link: &str, cx: &mut App) -> bool {
    let Some(handle) = cx.try_global::<crate::app_state::AppHandle>() else {
        return false;
    };
    handle
        .0
        .clone()
        .update(cx, |state, cx| state.open_teams_link(link, cx))
}

impl AppState {
    /// Commands a second `teams` process forwards: a Teams link to open, and the call end-to-end test.
    pub fn run_remote_command(&mut self, text: &str, cx: &mut Context<Self>) {
        match RemoteCommand::decode(text) {
            Some(RemoteCommand::Join(link)) => {
                self.join_link(&link, JoinMode::Direct, cx);
            }
            Some(RemoteCommand::HangUp) => self.leave_call(cx),
            Some(RemoteCommand::AdmitAll) => self.admit_all_call_guests(cx),
            Some(RemoteCommand::Unmute) => {
                self.send_call_command(CallCommand::Mute(MuteCommand::Unmute))
            }
            Some(RemoteCommand::Mute) => {
                self.send_call_command(CallCommand::Mute(MuteCommand::Mute))
            }
            Some(RemoteCommand::Camera(on)) => self.send_call_command(CallCommand::SetCamera(on)),
            Some(RemoteCommand::RefreshShareSources) => {
                self.send_call_command(CallCommand::RefreshShareSources)
            }
            Some(RemoteCommand::ShareScreen) => self.share_first_screen(),
            Some(RemoteCommand::StopShare) => self.send_call_command(CallCommand::StopShare),
            Some(RemoteCommand::Input(name)) => self.switch_input_for_test(&name),
            Some(RemoteCommand::EchoCall) => self.start_test_call(cx),
            Some(RemoteCommand::Hold(hold)) => self.send_call_command(CallCommand::Hold(hold)),
            Some(RemoteCommand::OpenLink(link)) => {
                if self.open_teams_link(&link, cx) {
                    return;
                }
                if teams_core::parse_teams_link(&link).is_some() {
                    // A Teams link this account cannot open in the app (a new chat with nobody to
                    // look up): the browser opens it, as a click on it does.
                    app_base::open_link::open_url(cx, &link);
                } else {
                    self.raise_notice(link_failure_notice(None, &self.orgs), None, cx);
                }
            }
            Some(RemoteCommand::Stats(path)) => {
                let _ = std::fs::write(path, self.call_stats().to_string());
            }
            None => {}
        }
    }

    /// Opens a Teams link in the app: a message at that message, a chat, channel or team as that
    /// conversation, a new-chat link as the 1:1 or a new chat draft with its people. A conversation the
    /// sidebar does not hold yet waits in `pending_link`; the shell retries it on every sidebar
    /// update, and a timer drops it after `LINK_WAIT` even when no update comes. `false` when the
    /// link is not one the app opens, or a new-chat link on an account that cannot look people up
    /// (see `can_find_people`); the caller hands it to the browser.
    ///
    /// The latest Teams link the user opened wins: an older link never navigates, fills the composer
    /// or raises its notice after a newer one was opened. `link_generation` numbers the links; a
    /// link that is still looking up its people checks it before it acts. Every link waits in
    /// `pending_link`, replacing an older one: a message or conversation link until its conversation
    /// is in the sidebar, a new-chat link until the app is ready (see `link_ready`) to find its people
    /// and its 1:1.
    pub fn open_teams_link(&mut self, link: &str, cx: &mut Context<Self>) -> bool {
        let Some(target) = teams_core::parse_teams_link(link) else {
            return false;
        };
        if matches!(target, TeamsLink::NewChat { .. }) && !self.can_find_people() {
            // Nobody here can look its people up: the browser opens it, as before links opened in
            // the app.
            return false;
        }
        self.link_generation += 1;
        let generation = self.link_generation;
        self.pending_link = Some(PendingLink {
            link: link.trim().to_owned(),
            target,
            since: Instant::now(),
            generation,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LINK_WAIT).await;
            this.update(cx, |state, cx| {
                // Only the link this timer was started for; a newer one has its own timer.
                if state
                    .pending_link
                    .as_ref()
                    .is_some_and(|pending| pending.generation == generation)
                {
                    state.drop_pending_link(cx);
                }
            })
            .ok();
        })
        .detach();
        self.open_pending_link(cx);
        true
    }

    /// Opens the pending link once its conversation is in the sidebar, a new-chat link once the app is
    /// ready to look up its people. A link that waited longer than
    /// `LINK_WAIT` is dropped, so a late sync never pulls the user away from what they opened since.
    /// After the first finished sync a missing conversation is given up at once: one the account does
    /// not have never arrives.
    /// A channel reply that is not in the cache opens at its root post: the post fetch loads root posts
    /// by id, not replies.
    pub fn open_pending_link(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.pending_link else {
            return;
        };
        if pending.since.elapsed() >= LINK_WAIT {
            self.drop_pending_link(cx);
            return;
        }
        if let TeamsLink::NewChat { .. } = &pending.target {
            // Looks its people up, so it waits for the engine and the chat list.
            if !self.link_ready() {
                return;
            }
            let Some(PendingLink {
                target:
                    TeamsLink::NewChat {
                        users,
                        topic,
                        message,
                    },
                generation,
                ..
            }) = self.pending_link.take()
            else {
                return;
            };
            self.open_new_chat_link(users, topic, message, generation, cx);
            return;
        }
        let Some(selection) = crate::app_state::selection_for(
            &self.sidebar,
            pending.target.conversation_id().unwrap_or_default(),
        ) else {
            if self.last_sync.is_some() {
                self.drop_pending_link(cx);
            }
            return;
        };
        let Some(PendingLink { target, .. }) = self.pending_link.take() else {
            return;
        };
        let TeamsLink::Message(target) = target else {
            self.show_selection(selection, cx);
            return;
        };
        let cached = self
            .store
            .messages_by_id(
                &target.conversation_id,
                std::slice::from_ref(&target.message_id),
            )
            .is_ok_and(|found| found.contains_key(&target.message_id));
        let message_id = match target.parent_message_id {
            Some(parent) if !cached => parent,
            _ => target.message_id,
        };
        self.show_message(selection, message_id, cx);
    }

    /// The user went somewhere themselves: the link waiting for its chat is dropped without a notice,
    /// and one still looking up its people finds a newer generation and does nothing.
    /// Nothing changes when no link is on its way.
    pub(crate) fn cancel_teams_link(&mut self) {
        if self.pending_link.is_none() && self.link_lookup.is_none() {
            return;
        }
        self.pending_link = None;
        self.link_lookup = None;
        self.link_generation += 1;
    }

    /// The link still waiting for its chat, for the next process of a restart (org switch, update).
    pub fn pending_link_to_keep(&self) -> Option<&str> {
        self.pending_link
            .as_ref()
            .filter(|pending| pending.since.elapsed() < LINK_WAIT)
            .map(|pending| pending.link.as_str())
    }

    /// The conversation never showed up: the window stays where it is and says so.
    fn drop_pending_link(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self.pending_link.take() {
            let text = link_failure_notice(Some(&pending.target), &self.orgs);
            self.raise_notice(text, None, cx);
        }
    }

    fn share_first_screen(&self) {
        let screen = self.call.as_ref().and_then(|call| {
            call.model
                .share_sources
                .iter()
                .find(|source| source.kind == ShareKind::Screen)
                .cloned()
        });
        if let Some(screen) = screen {
            self.send_call_command(CallCommand::StartShare(screen));
        }
    }

    /// Switches the call's microphone without saving it as the user's choice.
    fn switch_input_for_test(&self, name: &str) {
        if name == DEFAULT_DEVICE {
            self.send_call_command(CallCommand::SelectInput(DeviceChoice::SystemDefault));
            return;
        }
        let wanted = name.to_lowercase();
        let device = self.call.as_ref().and_then(|call| {
            call.model
                .devices
                .inputs
                .iter()
                .find(|device| device.name.to_lowercase().contains(&wanted))
                .map(|device| device.key())
        });
        if let Some(key) = device {
            self.send_call_command(CallCommand::SelectInput(DeviceChoice::Device(key)));
        }
    }

    fn call_stats(&self) -> serde_json::Value {
        let Some(call) = self.call.as_ref() else {
            return json!({ "inCall": false });
        };
        let model = &call.model;
        let sample = model.last_sample.clone().unwrap_or_default();
        json!({
            "inCall": true,
            "state": format!("{:?}", model.state),
            "muted": model.muted,
            "input": format!("{:?}", model.input),
            "hold": format!("{:?}", model.hold),
            "cameraOn": model.camera_on,
            "localShare": model.local_share_source.as_ref().map(|source| source.label()),
            "screenSharer": model.screen_sharer,
            "shareSources": model.share_sources.len(),
            "tiles": model.tiles.len(),
            "audioInPackets": sample.audio_in_packets,
            "audioOutPackets": sample.audio_out_packets,
            "audioInLevel": sample.audio_in_level,
            "audioOutLevel": sample.audio_out_level,
            "videoInPackets": sample.video.inbound_packets,
            "videoInFramesDecoded": sample.video.inbound_frames_decoded,
            "videoInSize": [sample.video.inbound_width, sample.video.inbound_height],
            "videoFramesReceived": sample.video.frames_received,
            "videoFramesPublished": sample.video.frames_published,
            "videoOutPackets": sample.video.outbound_packets,
            "videoOutFramesEncoded": sample.video.outbound_frames_encoded,
            "videoOutSize": [sample.video.outbound_width, sample.video.outbound_height],
            "shareInPackets": sample.share_in_packets,
            "shareOutPackets": sample.share_out_packets,
        })
    }
}

#[cfg(test)]
mod tests {
    use app_base::orgs::{Org, Orgs};
    use app_base::ui_locale::{tr, tr_with};
    use teams_core::{MessageLinkTarget, TeamsLink};

    use super::{RemoteCommand, link_failure_notice};

    #[test]
    fn commands_survive_the_trip_through_the_pipe() {
        for command in [
            RemoteCommand::Join("https://teams.microsoft.com/l/meetup-join/x".to_owned()),
            RemoteCommand::HangUp,
            RemoteCommand::AdmitAll,
            RemoteCommand::Unmute,
            RemoteCommand::Mute,
            RemoteCommand::Camera(true),
            RemoteCommand::Camera(false),
            RemoteCommand::RefreshShareSources,
            RemoteCommand::ShareScreen,
            RemoteCommand::StopShare,
            RemoteCommand::Stats("C:\\temp\\stats.json".to_owned()),
            RemoteCommand::Input("cable output".to_owned()),
            RemoteCommand::EchoCall,
            RemoteCommand::Hold(true),
            RemoteCommand::Hold(false),
            RemoteCommand::OpenLink(
                "msteams:/l/message/19%3Aa%40thread.v2/1?context=%7B%7D".to_owned(),
            ),
        ] {
            assert_eq!(RemoteCommand::decode(&command.encode()), Some(command));
        }
        assert_eq!(RemoteCommand::decode("join  "), None);
        assert_eq!(RemoteCommand::decode("reboot"), None);
        assert_eq!(RemoteCommand::decode("open-link  "), None);
    }

    const HOME: &str = "aaaa-01";
    const GUEST: &str = "bbbb-02";

    fn orgs(active: Option<&str>) -> Orgs {
        Orgs {
            active: active.map(str::to_owned),
            list: vec![
                Org {
                    id: HOME.into(),
                    name: "Contoso".into(),
                    guest: false,
                },
                Org {
                    id: GUEST.into(),
                    name: "Fabrikam".into(),
                    guest: true,
                },
            ],
        }
    }

    fn target(tenant_id: Option<&str>) -> TeamsLink {
        TeamsLink::Message(MessageLinkTarget {
            conversation_id: "19:ch@thread.tacv2".into(),
            message_id: "1791368000000".into(),
            parent_message_id: None,
            tenant_id: tenant_id.map(str::to_owned),
        })
    }

    fn channel(tenant_id: Option<&str>) -> TeamsLink {
        TeamsLink::Conversation {
            conversation_id: "19:ch@thread.tacv2".into(),
            tenant_id: tenant_id.map(str::to_owned),
        }
    }

    #[test]
    fn a_chat_or_channel_link_names_what_it_could_not_find() {
        assert_eq!(
            link_failure_notice(Some(&channel(None)), &orgs(None)),
            tr("conversation.notice.conversation_not_found")
        );
        assert_eq!(
            link_failure_notice(Some(&channel(Some(GUEST))), &orgs(None)),
            tr_with(
                "conversation.notice.conversation_other_org",
                &[("name", "Fabrikam")]
            )
        );
    }

    #[test]
    fn a_new_chat_link_that_did_not_open_says_so() {
        let new_chat = TeamsLink::NewChat {
            users: vec!["ann@contoso.com".into()],
            topic: None,
            message: None,
        };
        assert_eq!(
            link_failure_notice(Some(&new_chat), &orgs(None)),
            "Could not open that new chat link"
        );
    }

    #[test]
    fn an_unreadable_link_says_so() {
        assert_eq!(
            link_failure_notice(None, &orgs(None)),
            tr("conversation.notice.link_unreadable")
        );
    }

    #[test]
    fn a_link_whose_chat_never_synced_is_not_found() {
        // A chat link names no org; a channel link of the open org or of a tenant outside the account
        // gives no better hint.
        for tenant_id in [None, Some(HOME), Some("cccc-03")] {
            assert_eq!(
                link_failure_notice(Some(&target(tenant_id)), &orgs(None)),
                tr("conversation.notice.message_not_found"),
                "{tenant_id:?}"
            );
        }
        assert_eq!(
            link_failure_notice(Some(&target(Some(GUEST))), &orgs(Some(GUEST))),
            tr("conversation.notice.message_not_found")
        );
    }

    #[test]
    fn a_link_into_another_org_of_the_account_names_it() {
        assert_eq!(
            link_failure_notice(Some(&target(Some("BBBB-02"))), &orgs(None)),
            tr_with(
                "conversation.notice.link_other_org",
                &[("name", "Fabrikam")]
            )
        );
        assert_eq!(
            link_failure_notice(Some(&target(Some(HOME))), &orgs(Some(GUEST))),
            tr_with("conversation.notice.link_other_org", &[("name", "Contoso")])
        );
    }
}
