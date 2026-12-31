//! `respaldo link` gives this machine to an account on a server.

use crate::{
    Output,
    config::{Identity, key_path, new_key, read_key, server_address},
    link::Link,
    schedule::system,
};
use anyhow::{Result, bail};
use respaldo_protocol::{Greeting, Hello, fingerprint, public, say, valid_label};
use serde_json::json;
use std::{path::Path, time::Duration};
use tokio::time::sleep;

pub async fn link(path: &Path, server: &str, token: Option<String>, again: bool, json: bool) -> Result<Output> {
    let server = server_address(server)?;
    let mut identity = Identity::load(path)?.unwrap_or_default();
    // The old key works until the new one does. After an interruption the same new key goes on.
    let (current, waiting) = (key_path(path), path.with_file_name("new.key"));
    if !identity.machine.is_empty() && !again && !waiting.exists() {
        bail!("this machine is already {} on {}. To link it again, add --again", identity.machine, identity.server);
    }
    let key = if waiting.exists() { read_key(&waiting)? } else { new_key(&waiting)? };
    let link = Link::guest(server.clone(), key.clone())?;
    let hello = Hello { name: host_name(), system: system(), token };
    let mut shown = String::new();
    let linked = loop {
        // A wrong address is told at once. Later the server may be away for a while.
        match if shown.is_empty() { link.hello_soon(&hello).await? } else { link.hello(&hello).await? } {
            Greeting::Linked(linked) => break linked,
            Greeting::Code(code) if code != shown => {
                let key = fingerprint(&public(&key));
                let text = format!(
                    "\nOpen {server}/link in your browser, sign in, and type this code:\n\n    {}\n\nThe panel shows the \
                     key of this machine. It has to be the same as this one:\n\n    {}\n\nWaiting...",
                    readable_code(&code),
                    key
                );
                say(if json { json!({"code": readable_code(&code), "key": key}).to_string() } else { text });
                shown = code;
            }
            Greeting::Code(_) => {}
        }
        sleep(Duration::from_secs(3)).await;
    };
    if linked.server != identity.server_key {
        identity = Identity::default(); // another server may have other machines with the same names
    } else if current.exists() {
        identity.trust(&identity.machine.clone(), &public(&read_key(&current)?));
    }
    identity = Identity { server, server_key: linked.server, machine: linked.machine, ..identity };
    // If it stops between these two, the next try finds the new key and goes on.
    identity.save(path)?;
    std::fs::rename(&waiting, &current)?;
    let text = format!("This machine is now {} on {}", identity.machine, identity.server);
    Ok(Output::new(text, json!({"machine": identity.machine, "server": identity.server})))
}

/// In two halves. The panel accepts it with and without the dash.
fn readable_code(code: &str) -> String {
    let harmless: String = code.chars().filter(char::is_ascii_alphanumeric).collect();
    harmless.split_at_checked(4).map_or(harmless.clone(), |(a, b)| format!("{a}-{b}"))
}

fn host_name() -> String {
    let mut buffer = [0; 256];
    // SAFETY: the pointer and the length belong to the buffer, and the last byte stays 0.
    let result = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len() - 1) };
    let name = String::from_utf8_lossy(buffer.split(|byte| *byte == 0).next().unwrap_or_default()).into_owned();
    if result == 0 && valid_label(&name) { name } else { "a machine without a name".into() }
}
