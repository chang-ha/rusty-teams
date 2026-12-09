use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::json;
use session::trusted_url::{HostRule, trusted_https_url};

const LINK_HOST: &str = "https://teams.microsoft.com";
const DEEP_LINK_HOST: &str = "https://teams.cloud.microsoft";
const OUTLOOK_COMPOSE: &str = "https://outlook.office.com/mail/deeplink/compose";

const ENCODE_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelLinkInput {
    pub tenant_id: String,
    pub group_id: String,
    pub channel_id: String,
    pub team_name: String,
    pub channel_name: String,
    pub root_id: String,
    pub message_id: String,
    pub created_ms: i64,
}

fn encode(value: &str) -> String {
    utf8_percent_encode(value, ENCODE_COMPONENT).to_string()
}

/// Outlook on the web opens a new mail with this subject and plain text body; nothing is sent.
pub fn outlook_compose_link(subject: &str, body: &str) -> String {
    format!(
        "{OUTLOOK_COMPOSE}?subject={}&body={}",
        encode(subject),
        encode(body)
    )
}

/// `notes_oid` is the own object id, needed for the notes chat only.
pub fn chat_message_link(
    conversation_id: &str,
    message_id: &str,
    notes_oid: Option<&str>,
) -> String {
    let mut context = json!({"contextType": "chat"});
    if let Some(oid) = notes_oid {
        context["oid"] = json!(oid);
    }
    format!(
        "{LINK_HOST}/l/message/{conversation_id}/{message_id}?context={}",
        encode(&context.to_string())
    )
}

pub fn chat_link(conversation_id: &str) -> String {
    let context = json!({"contextType": "chat"});
    format!(
        "{LINK_HOST}/l/chat/{conversation_id}/conversations?context={}",
        encode(&context.to_string())
    )
}

pub fn channel_message_link(input: &ChannelLinkInput) -> String {
    format!(
        "{LINK_HOST}/l/message/{}/{}?tenantId={}&groupId={}&parentMessageId={}&teamName={}&channelName={}&createdTime={}",
        input.channel_id,
        input.message_id,
        encode(&input.tenant_id),
        encode(&input.group_id),
        encode(&input.root_id),
        encode(&input.team_name),
        encode(&input.channel_name),
        input.created_ms
    )
}

pub fn channel_tab_link(channel_id: &str, tab_id: &str, label: &str) -> String {
    format!(
        "{LINK_HOST}/l/channel/{channel_id}/tab%3A%3A{}?label={}",
        encode(tab_id),
        encode(label)
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelAddress {
    pub tenant_id: String,
    pub group_id: String,
    pub channel_id: String,
    pub channel_name: String,
    pub membership_type: Option<String>,
}

pub fn channel_link(address: &ChannelAddress) -> String {
    let separate_roster = address.membership_type.as_deref().is_some_and(|kind| {
        kind.eq_ignore_ascii_case("private") || kind.eq_ignore_ascii_case("shared")
    });
    format!(
        "{DEEP_LINK_HOST}/l/channel/{}/{}?groupId={}&tenantId={}{}",
        encode(&address.channel_id),
        encode(&address.channel_name),
        encode(&address.group_id),
        encode(&address.tenant_id),
        if separate_roster { "&ngc=true" } else { "" }
    )
}

pub fn team_link(team_thread_id: &str, group_id: &str, tenant_id: &str) -> String {
    format!(
        "{DEEP_LINK_HOST}/l/team/{}/conversations?groupId={}&tenantId={}",
        encode(team_thread_id),
        encode(group_id),
        encode(tenant_id)
    )
}

/// Where a Teams message link points: the conversation, the message and, for a channel reply, its root post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageLinkTarget {
    pub conversation_id: String,
    pub message_id: String,
    pub parent_message_id: Option<String>,
    /// The org of a channel link (`tenantId`); chat links do not name one.
    pub tenant_id: Option<String>,
}

const MSTEAMS_SCHEME: &str = "msteams:";
const TEAMS_LINK_HOSTS: [&str; 2] = ["teams.microsoft.com", "teams.cloud.microsoft"];
const TEAMS_LINK_RULES: [HostRule; 2] = [
    HostRule::Exact(TEAMS_LINK_HOSTS[0]),
    HostRule::Exact(TEAMS_LINK_HOSTS[1]),
];
const LAUNCHER_PATH: &str = "/dl/launcher/launcher.html";

/// Any Teams link the app opens itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamsLink {
    Message(MessageLinkTarget),
    /// A chat, a channel or a team (its General channel has the team's thread id).
    Conversation {
        conversation_id: String,
        tenant_id: Option<String>,
    },
    /// `/l/chat/0/0?users=…`: a chat with these people, text prefilled, nothing sent.
    NewChat {
        users: Vec<String>,
        topic: Option<String>,
        message: Option<String>,
    },
}

impl TeamsLink {
    /// The org a channel or team link names (`tenantId`).
    pub fn tenant_id(&self) -> Option<&str> {
        match self {
            TeamsLink::Message(target) => target.tenant_id.as_deref(),
            TeamsLink::Conversation { tenant_id, .. } => tenant_id.as_deref(),
            TeamsLink::NewChat { .. } => None,
        }
    }

    pub fn conversation_id(&self) -> Option<&str> {
        match self {
            TeamsLink::Message(target) => Some(&target.conversation_id),
            TeamsLink::Conversation {
                conversation_id, ..
            } => Some(conversation_id),
            TeamsLink::NewChat { .. } => None,
        }
    }
}

/// The path of a Teams link after its host, without the leading `/`, with its query:
/// `l/chat/19:…/conversations?context=…`. Takes `https://` on both Teams hosts, `msteams:` with or
/// without a host, and the launcher page. Anything else gives `None`.
fn teams_path(link: &str) -> Option<String> {
    let link = link.trim().trim_matches('"');
    match link.get(..MSTEAMS_SCHEME.len()) {
        Some(scheme) if scheme.eq_ignore_ascii_case(MSTEAMS_SCHEME) => {
            let path = link[MSTEAMS_SCHEME.len()..].trim_start_matches('/');
            // `msteams://teams.microsoft.com/l/…` names the host after the scheme.
            let path = TEAMS_LINK_HOSTS
                .iter()
                .find_map(|host| {
                    path.get(..host.len() + 1)
                        .filter(|head| head.eq_ignore_ascii_case(&format!("{host}/")))
                        .map(|_| &path[host.len() + 1..])
                })
                .unwrap_or(path);
            Some(path.to_owned())
        }
        _ => {
            let url = trusted_https_url(link, &TEAMS_LINK_RULES)?;
            if url.path().eq_ignore_ascii_case(LAUNCHER_PATH) {
                let inner = url
                    .query_pairs()
                    .find(|(key, _)| key == "url")?
                    .1
                    .into_owned();
                let inner = inner.strip_prefix("/_#").unwrap_or(&inner);
                return inner.strip_prefix('/').map(str::to_owned);
            }
            let mut path = url.path().trim_start_matches('/').to_owned();
            if let Some(query) = url.query() {
                path.push('?');
                path.push_str(query);
            }
            Some(path)
        }
    }
}

fn query_parameter(query: &str, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// A percent-decoded `<digits>:<id>` conversation id, or `None`.
fn conversation_id(segment: &str) -> Option<String> {
    let id = percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .ok()?
        .into_owned();
    let (kind, rest) = id.split_once(':')?;
    let valid = !kind.is_empty()
        && kind.bytes().all(|byte| byte.is_ascii_digit())
        && !rest.is_empty()
        && !rest.chars().any(char::is_whitespace);
    valid.then_some(id)
}

fn message_target(rest: &str, query: &str) -> Option<MessageLinkTarget> {
    let mut parts = rest.split('/');
    let conversation_id = conversation_id(parts.next()?)?;
    let message_id = parts.next()?.to_owned();
    if message_id.is_empty() || !message_id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let parent_message_id = query_parameter(query, "parentMessageId")
        .filter(|parent| parent != &message_id && parent.bytes().all(|byte| byte.is_ascii_digit()));
    Some(MessageLinkTarget {
        conversation_id,
        message_id,
        parent_message_id,
        tenant_id: query_parameter(query, "tenantId"),
    })
}

/// Reads a Teams link the app opens itself: a message (the reverse of [`chat_message_link`] and
/// [`channel_message_link`]), a chat ([`chat_link`]), a channel ([`channel_link`]), a team
/// ([`team_link`]) or a new chat with people (`/l/chat/0/0?users=…&topicName=…&message=…`).
/// A tab, meeting, app or call link gives `None`.
pub fn parse_teams_link(link: &str) -> Option<TeamsLink> {
    let path = teams_path(link)?;
    let (path, query) = path.split_once('?').unwrap_or((path.as_str(), ""));
    if let Some(rest) = path.strip_prefix("l/message/") {
        return message_target(rest, query).map(TeamsLink::Message);
    }
    let tenant_id = query_parameter(query, "tenantId");
    if let Some(rest) = path.strip_prefix("l/chat/") {
        if rest == "0/0" || rest.starts_with("0/0/") {
            let users: Vec<String> = query_parameter(query, "users")?
                .split(',')
                .map(str::trim)
                .filter(|user| !user.is_empty())
                .map(str::to_owned)
                .collect();
            return (!users.is_empty()).then(|| TeamsLink::NewChat {
                users,
                topic: query_parameter(query, "topicName"),
                message: query_parameter(query, "message"),
            });
        }
        let conversation_id = conversation_id(rest.split('/').next()?)?;
        return Some(TeamsLink::Conversation {
            conversation_id,
            tenant_id,
        });
    }
    if let Some(rest) = path.strip_prefix("l/channel/") {
        let mut parts = rest.split('/');
        let conversation_id = conversation_id(parts.next()?)?;
        let second = percent_encoding::percent_decode_str(parts.next().unwrap_or(""))
            .decode_utf8_lossy()
            .to_ascii_lowercase();
        if second.starts_with("tab::") {
            return None;
        }
        return Some(TeamsLink::Conversation {
            conversation_id,
            tenant_id,
        });
    }
    if let Some(rest) = path.strip_prefix("l/team/") {
        let conversation_id = conversation_id(rest.split('/').next()?)?;
        return Some(TeamsLink::Conversation {
            conversation_id,
            tenant_id,
        });
    }
    None
}

/// Reads a Teams message link; any other link, a chat link included, gives `None`.
pub fn parse_message_link(link: &str) -> Option<MessageLinkTarget> {
    match parse_teams_link(link)? {
        TeamsLink::Message(target) => Some(target),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat_target(conversation_id: &str, message_id: &str) -> Option<MessageLinkTarget> {
        Some(MessageLinkTarget {
            conversation_id: conversation_id.into(),
            message_id: message_id.into(),
            parent_message_id: None,
            tenant_id: None,
        })
    }

    #[test]
    fn a_built_chat_link_reads_back() {
        let link = chat_message_link("19:abc@thread.v2", "1791368000000", None);
        assert_eq!(
            parse_message_link(&link),
            chat_target("19:abc@thread.v2", "1791368000000")
        );
        let notes = chat_message_link("48:notes", "1791368000000", Some("aa-bb"));
        assert_eq!(
            parse_message_link(&notes),
            chat_target("48:notes", "1791368000000")
        );
    }

    #[test]
    fn a_built_channel_link_reads_back_with_its_root_post() {
        let input = ChannelLinkInput {
            tenant_id: "tenant-1".into(),
            group_id: "group-1".into(),
            channel_id: "19:chan@thread.tacv2".into(),
            team_name: "R&D Team".into(),
            channel_name: "General: News".into(),
            root_id: "1791368000000".into(),
            message_id: "1791368000555".into(),
            created_ms: 1791368000555,
        };
        assert_eq!(
            parse_message_link(&channel_message_link(&input)),
            Some(MessageLinkTarget {
                conversation_id: "19:chan@thread.tacv2".into(),
                message_id: "1791368000555".into(),
                parent_message_id: Some("1791368000000".into()),
                tenant_id: Some("tenant-1".into()),
            })
        );
    }

    #[test]
    fn a_root_post_link_has_no_parent() {
        let link = "https://teams.microsoft.com/l/message/19:chan@thread.tacv2/1791368000000?groupId=g&parentMessageId=1791368000000";
        assert_eq!(
            parse_message_link(link),
            chat_target("19:chan@thread.tacv2", "1791368000000")
        );
    }

    #[test]
    fn the_os_handler_forms_read_the_same() {
        let want = chat_target("19:abc_def@unq.gbl.spaces", "1791368000000");
        for link in [
            "msteams:/l/message/19%3Aabc_def%40unq.gbl.spaces/1791368000000?context=%7B%22contextType%22%3A%22chat%22%7D",
            "msteams:///l/message/19:abc_def@unq.gbl.spaces/1791368000000",
            "msteams://teams.microsoft.com/l/message/19:abc_def@unq.gbl.spaces/1791368000000",
            "MSTEAMS:/l/message/19%3aabc_def%40unq.gbl.spaces/1791368000000",
            "https://teams.microsoft.com/l/message/19%3Aabc_def%40unq.gbl.spaces/1791368000000?context=%7B%7D",
            "https://teams.cloud.microsoft/l/message/19:abc_def@unq.gbl.spaces/1791368000000",
            "\"msteams:/l/message/19:abc_def@unq.gbl.spaces/1791368000000\" ",
            "https://teams.microsoft.com/dl/launcher/launcher.html?url=%2F_%23%2Fl%2Fmessage%2F19%3Aabc_def%40unq.gbl.spaces%2F1791368000000%3Fcontext%3D%257B%257D&type=message",
            "https://teams.cloud.microsoft/dl/launcher/launcher.html?url=%2Fl%2Fmessage%2F19%3Aabc_def%40unq.gbl.spaces%2F1791368000000",
        ] {
            assert_eq!(parse_message_link(link), want, "{link}");
        }
    }

    #[test]
    fn other_links_are_not_message_links() {
        for link in [
            "",
            "hello",
            "https://teams.microsoft.com/l/chat/19:abc@thread.v2/conversations",
            "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0",
            "https://example.com/l/message/19:abc@thread.v2/1791368000000",
            "msteams:/l/message/19:abc@thread.v2",
            "msteams:/l/message/19:abc@thread.v2/not-a-number",
            "msteams:/l/message/abc@thread.v2/1791368000000",
            "msteams:/l/message/19:/1791368000000",
            "msteams:/l/message/19%3Aab%20c/1791368000000",
            "msteams:/l/message/19%FF/1791368000000",
            "https://teams.microsoft.com/dl/launcher/launcher.html?type=message",
            "https://teams.microsoft.com/dl/launcher/launcher.html?url=https%3A%2F%2Fexample.com%2Fl%2Fmessage%2F19%3Ax%2F1",
            "http://teams.microsoft.com/l/message/19:abc@thread.v2/1791368000000",
            "https://teams.microsoft.com:8443/l/message/19:abc@thread.v2/1791368000000",
            "https://a@teams.microsoft.com/l/message/19:abc@thread.v2/1791368000000",
            "https://teams.microsoft.com.evil.example/l/message/19:abc@thread.v2/1791368000000",
            "https://evil.example\\.teams.microsoft.com/l/message/19:abc@thread.v2/1791368000000",
        ] {
            assert_eq!(parse_message_link(link), None, "{link}");
        }
    }

    #[test]
    fn chat_link_keeps_ids_raw_and_encodes_context() {
        assert_eq!(
            chat_message_link("19:abc@thread.v2", "1791368000000", None),
            "https://teams.microsoft.com/l/message/19:abc@thread.v2/1791368000000?context=%7B%22contextType%22%3A%22chat%22%7D"
        );
    }

    #[test]
    fn chat_link_opens_the_conversation() {
        assert_eq!(
            chat_link("19:abc@thread.v2"),
            "https://teams.microsoft.com/l/chat/19:abc@thread.v2/conversations?context=%7B%22contextType%22%3A%22chat%22%7D"
        );
    }

    #[test]
    fn outlook_compose_link_encodes_subject_and_body() {
        assert_eq!(
            outlook_compose_link("Release & plan", "Ada\nhi there"),
            "https://outlook.office.com/mail/deeplink/compose?subject=Release%20%26%20plan&body=Ada%0Ahi%20there"
        );
    }

    #[test]
    fn notes_link_carries_the_object_id() {
        assert_eq!(
            chat_message_link("48:notes", "1791368000000", Some("aa-bb")),
            "https://teams.microsoft.com/l/message/48:notes/1791368000000?context=%7B%22contextType%22%3A%22chat%22%2C%22oid%22%3A%22aa-bb%22%7D"
        );
    }

    #[test]
    fn channel_link_encodes_names_and_orders_params() {
        let input = ChannelLinkInput {
            tenant_id: "tenant-1".into(),
            group_id: "group-1".into(),
            channel_id: "19:chan@thread.tacv2".into(),
            team_name: "R&D Team".into(),
            channel_name: "General: News".into(),
            root_id: "1791368000000".into(),
            message_id: "1791368000555".into(),
            created_ms: 1791368000555,
        };
        assert_eq!(
            channel_message_link(&input),
            "https://teams.microsoft.com/l/message/19:chan@thread.tacv2/1791368000555?tenantId=tenant-1&groupId=group-1&parentMessageId=1791368000000&teamName=R%26D%20Team&channelName=General%3A%20News&createdTime=1791368000555"
        );
    }

    #[test]
    fn tab_link_points_at_the_tab_in_its_channel() {
        assert_eq!(
            channel_tab_link("19:chan@thread.tacv2", "a1-b2", "Sprint board"),
            "https://teams.microsoft.com/l/channel/19:chan@thread.tacv2/tab%3A%3Aa1-b2?label=Sprint%20board"
        );
    }

    fn address(membership_type: Option<&str>) -> ChannelAddress {
        ChannelAddress {
            tenant_id: "tenant-1".into(),
            group_id: "group-1".into(),
            channel_id: "19:chan@thread.tacv2".into(),
            channel_name: "R&D News".into(),
            membership_type: membership_type.map(str::to_owned),
        }
    }

    #[test]
    fn channel_link_encodes_the_id_and_name_like_teams() {
        assert_eq!(
            channel_link(&address(Some("standard"))),
            "https://teams.cloud.microsoft/l/channel/19%3Achan%40thread.tacv2/R%26D%20News?groupId=group-1&tenantId=tenant-1"
        );
    }

    #[test]
    fn private_and_shared_channel_links_carry_ngc() {
        for kind in ["private", "shared"] {
            assert!(channel_link(&address(Some(kind))).ends_with("&tenantId=tenant-1&ngc=true"));
        }
        assert!(!channel_link(&address(None)).contains("ngc"));
    }

    #[test]
    fn team_link_points_at_the_conversations_of_the_team_thread() {
        assert_eq!(
            team_link("19:general@thread.tacv2", "group-1", "tenant-1"),
            "https://teams.cloud.microsoft/l/team/19%3Ageneral%40thread.tacv2/conversations?groupId=group-1&tenantId=tenant-1"
        );
    }

    fn conversation(conversation_id: &str, tenant_id: Option<&str>) -> Option<TeamsLink> {
        Some(TeamsLink::Conversation {
            conversation_id: conversation_id.into(),
            tenant_id: tenant_id.map(str::to_owned),
        })
    }

    #[test]
    fn a_message_link_reads_as_a_message() {
        let link = chat_message_link("19:abc@thread.v2", "1791368000000", None);
        assert_eq!(
            parse_teams_link(&link),
            chat_target("19:abc@thread.v2", "1791368000000").map(TeamsLink::Message)
        );
    }

    #[test]
    fn chat_channel_and_team_links_read_as_conversations() {
        assert_eq!(
            parse_teams_link(&chat_link("19:abc@thread.v2")),
            conversation("19:abc@thread.v2", None)
        );
        let address = ChannelAddress {
            tenant_id: "t-1".into(),
            group_id: "g-1".into(),
            channel_id: "19:ch@thread.tacv2".into(),
            channel_name: "General talk".into(),
            membership_type: None,
        };
        assert_eq!(
            parse_teams_link(&channel_link(&address)),
            conversation("19:ch@thread.tacv2", Some("t-1"))
        );
        assert_eq!(
            parse_teams_link(&team_link("19:team@thread.tacv2", "g-1", "t-1")),
            conversation("19:team@thread.tacv2", Some("t-1"))
        );
        for link in [
            "msteams:/l/chat/19:abc@thread.v2/conversations",
            "msteams://teams.microsoft.com/l/chat/19:abc@thread.v2/conversations",
            "https://teams.cloud.microsoft/l/chat/19%3Aabc%40thread.v2/conversations?context=%7B%7D",
            "https://teams.microsoft.com/dl/launcher/launcher.html?url=%2F_%23%2Fl%2Fchat%2F19%3Aabc%40thread.v2%2Fconversations&type=chat",
        ] {
            assert_eq!(
                parse_teams_link(link),
                conversation("19:abc@thread.v2", None),
                "{link}"
            );
        }
    }

    #[test]
    fn a_new_chat_link_carries_people_topic_and_text() {
        assert_eq!(
            parse_teams_link(
                "https://teams.microsoft.com/l/chat/0/0?users=ann@contoso.com,%20bob@contoso.com&topicName=Prep%20meeting&message=Hi%20all"
            ),
            Some(TeamsLink::NewChat {
                users: vec!["ann@contoso.com".into(), "bob@contoso.com".into()],
                topic: Some("Prep meeting".into()),
                message: Some("Hi all".into()),
            })
        );
        assert_eq!(
            parse_teams_link("msteams:/l/chat/0/0?users=ann@contoso.com&message="),
            Some(TeamsLink::NewChat {
                users: vec!["ann@contoso.com".into()],
                topic: None,
                message: None,
            })
        );
    }

    #[test]
    fn links_that_open_nothing_in_the_app() {
        let tab = channel_tab_link("19:ch@thread.tacv2", "tab-1", "Wiki");
        for link in [
            "https://teams.microsoft.com/l/chat/0/0",
            "https://teams.microsoft.com/l/chat/0/0?users=%20,",
            tab.as_str(),
            "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x%40thread.v2/0",
            "https://teams.microsoft.com/l/chat/abc/conversations",
            "https://teams.microsoft.com/l/channel/19%3Aab%20c/General",
            "https://teams.microsoft.com/l/team/",
            "https://example.com/l/chat/19:abc@thread.v2/conversations",
            "https://teams.microsoft.com/l/app/123",
        ] {
            assert_eq!(parse_teams_link(link), None, "{link}");
        }
    }
}
