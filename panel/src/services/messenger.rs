//! Sends messages to the channels of the users.

use std::net::{IpAddr, Ipv6Addr, SocketAddr, ToSocketAddrs};

use laravel::http::client::reqwest::dns::{Addrs, Name, Resolve, Resolving};
use laravel::http::client::reqwest::redirect::Policy;
use laravel::http::client::{self, Error, PendingRequest};
use laravel::model::update;
use laravel::prelude::*;
use laravel::task;
use serde_json::json;

use crate::config::Panel;
use crate::models::{Channel, ChannelKind};

/// Discord takes no longer ones.
const MOST_LETTERS: usize = 1900;

#[derive(Clone, Debug)]
pub struct Message {
    pub title: String,
    pub text: String,
}

/// Sends a message and remembers on the channel why it did not arrive.
pub async fn send(channel: &mut Channel, message: &Message) -> laravel::Result<bool> {
    let mut problem = None;
    for text in parts(&message.text) {
        problem = deliver(channel, &message.title, &text).await.err();
        if problem.is_some() {
            break;
        }
    }
    let arrived = problem.is_none();
    if channel.last_error != problem {
        update!(channel { last_error: problem }).await?;
    }
    Ok(arrived)
}

/// The problem is a sentence for the user. It never has the address in it, because that is as good as a password.
async fn deliver(channel: &Channel, title: &str, text: &str) -> Result<(), String> {
    let is_internal_allowed = laravel::config().section::<Panel>().allow_internal_webhooks;
    let request = request_for(channel, title, text);
    if !is_internal_allowed && request.url().is_ok_and(|url| names_internal_address(url.host_str())) {
        return Err(INTERNAL.to_owned());
    }
    let answer = request
        .redact_url()
        .timeout(10.seconds())
        .configure_transport(move |transport| {
            // A redirect or a proxy would be a way around the check of the address.
            let transport = transport.redirect(Policy::none()).no_proxy();
            if is_internal_allowed {
                transport
            } else {
                transport.dns_resolver(PublicOnly)
            }
        })
        .ensure_successful()
        // Nobody reads the answer, and the service of a user could send one that never ends.
        .stream()
        .await;
    match answer {
        Ok(_) => Ok(()),
        Err(Error::Status(response)) => Err(format!("The service answered with {}.", response.status())),
        Err(Error::Connection(error)) if error.is_timeout() => Err("The service did not answer in time.".to_owned()),
        Err(_) => Err("The service cannot be reached, or its address is not on the public internet.".to_owned()),
    }
}

const INTERNAL: &str = "This address is not on the public internet. The administrator of the server can allow it.";

/// As many messages as the text needs. A line stays whole if one message can have it.
fn parts(text: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    for line in text.lines() {
        let letters: Vec<char> = line.chars().collect();
        for piece in letters.chunks(MOST_LETTERS) {
            let last = parts.last_mut().expect("there is one from the start");
            let piece: String = piece.iter().collect();
            if last.is_empty() {
                *last = piece;
            } else if last.chars().count() + piece.chars().count() < MOST_LETTERS {
                *last = format!("{last}\n{piece}");
            } else {
                parts.push(piece);
            }
        }
    }
    parts
}

fn request_for(channel: &Channel, title: &str, text: &str) -> PendingRequest {
    let address = channel.address.as_str();
    let token = channel.token.as_ref().map(|token| token.as_str());
    match channel.kind {
        ChannelKind::Telegram => {
            let bot = format!("https://api.telegram.org/bot{}/sendMessage", token.unwrap_or_default());
            client::post(bot).json(json!({ "chat_id": address, "text": format!("{title}\n{text}") }))
        }
        ChannelKind::Ntfy => {
            let request = client::post(address)
                .header("title", title)
                .body(text.to_owned(), "text/plain; charset=utf-8");
            match token {
                Some(token) => request.token(token),
                None => request,
            }
        }
        ChannelKind::Webhook => client::post(address).json(json!({ "title": title, "text": text })),
        ChannelKind::Discord => client::post(address).json(json!({ "content": format!("**{title}**\n{text}") })),
        ChannelKind::Slack => client::post(address).json(json!({ "text": format!("*{title}*\n{text}") })),
    }
}

/// Looks up names, and forgets the addresses that are not on the public internet. The check is here and not before
/// the request, because a name can get another address in between.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = task::spawn_blocking(move || (name.as_str(), 0).to_socket_addrs()).await??;
            let public: Vec<SocketAddr> = found.filter(|address| is_public(address.ip())).collect();
            if public.is_empty() {
                Err(INTERNAL.into())
            } else {
                Ok(Box::new(public.into_iter()) as Addrs)
            }
        })
    }
}

/// An address that is written as a number is never looked up.
fn names_internal_address(host: Option<&str>) -> bool {
    let host = host.unwrap_or_default().trim_matches(['[', ']']);
    host.parse().is_ok_and(|address| !is_public(address))
}

fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [first, second, third, _] = address.octets();
            !(address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || address.is_documentation()
                || matches!(
                    (first, second, third),
                    (0 | 224.., ..) | (100, 64..=127, _) | (192, 0, 0) | (198, 18 | 19, _)
                ))
        }
        IpAddr::V6(address) => match address.to_ipv4_mapped() {
            Some(address) => is_public(address.into()),
            // The public internet is 2000::/3. Two parts of it lead to IPv4 addresses, and one is for documentation.
            None => address.segments()[0] & 0xe000 == 0x2000 && !leads_elsewhere(address),
        },
    }
}

fn leads_elsewhere(address: Ipv6Addr) -> bool {
    matches!(address.segments()[..2], [0x2002, _] | [0x2001, 0 | 0xdb8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_becomes_more_messages_and_loses_nothing() {
        let lines = |count: usize| vec!["x".repeat(99); count].join("\n");
        assert_eq!(parts(""), [""]);
        assert_eq!(parts(&lines(19)), [lines(19)]);
        assert_eq!(parts(&lines(39)), [lines(19), lines(19), lines(1)]);
        let line = "é".repeat(2000);
        assert_eq!(parts(&format!("a\n{line}")), ["a", &"é".repeat(1900), &"é".repeat(100)]);
    }

    #[test]
    fn only_addresses_on_the_public_internet_are_public() {
        for public in [
            "1.1.1.1",
            "100.63.0.1",
            "172.32.0.1",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
        ] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
        for internal in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "fd00::1",
            "fe80::1",
            "2002:7f00:1::",
        ] {
            assert!(!is_public(internal.parse().unwrap()), "{internal}");
        }
    }
}
