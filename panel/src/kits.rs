//! The recovery kits, as text that somebody can follow on the day when the panel is gone.

use std::fmt::Write;

use crate::services::vault::{AppKit, OffsiteKit, short_name};

/// `server` is the public key of the vault.
pub fn of_app(app: &str, AppKit { password, trust }: &AppKit, server: &str) -> String {
    let name = short_name(app);
    let mut keys = String::new();
    for (machine, public) in trust {
        let _ = writeln!(keys, "{machine:?} = {public:?}");
    }
    format!(
        r#"RESPALDO: RECOVERY KIT OF {app}

Keep this file in a safe place that is not the server and not the machine, such as a
password manager. Whoever has it and the backups can read every file in them.

App:                  {app}
Restic password:      {password}
Key of the server:    {server}


1. THE SERVER WORKS, AND THE MACHINE IS LOST

Install Respaldo on the new machine and link it with the name of the old one:

    respaldo link <address of the server>

Name the app in ~/.config/respaldo/config.toml, as it was before, and get it back:

    respaldo init {name}
    respaldo list {name}
    respaldo restore {name} --target back

The new server_key in ~/.config/respaldo/link.toml has to be the key from above. If
the new machine does not know who made the old backups, add these lines at the end
of config.toml. They are the keys of the machines that signed them:

    [trust]
{keys}

2. ONLY THE FILES OF THE SERVER ARE LEFT

The backups are a normal restic repository, in the folder apps/{app} of the data of
the server. Get restic from https://restic.net, and type the password from above:

    restic -r <data of the server>/apps/{app} snapshots
    restic -r <data of the server>/apps/{app} restore <ID from that list> --target back

The files and each database of a backup have an ID of their own in that list.

If only the off-site copy is left, the administrator of the server gets that folder
out of it first, with the recovery kit of the server.
"#,
        keys = indent(&keys),
    )
}

/// `address` is where the machines find this server.
pub fn of_offsite(kit: &OffsiteKit, address: &str) -> String {
    let OffsiteKit {
        repository, password, ..
    } = kit;
    let keys: &[&str] = match repository.split_once(':') {
        Some(("s3", _)) => &["AWS_ACCESS_KEY_ID=<key ID>", "AWS_SECRET_ACCESS_KEY=<key>"],
        Some(("b2", _)) => &["B2_ACCOUNT_ID=<key ID>", "B2_ACCOUNT_KEY=<key>"],
        _ => &[],
    };
    let region = kit.region.iter().map(|region| format!("AWS_DEFAULT_REGION={region}"));
    let variables: String = keys
        .iter()
        .map(|key| (*key).to_owned())
        .chain(region)
        .map(|variable| format!("    export {variable}\n"))
        .collect();
    format!(
        r#"RESPALDO: RECOVERY KIT OF THE OFF-SITE COPY

Keep this file in a safe place that is not the server, such as a password manager.
Without the password nobody can read the copy, and nobody can make a new one.
Whoever has it and can reach the copy can read all backups of all accounts.

Address of the copy:   {repository}
Recovery password:     {password}
Address of the server: {address}

You also need a way to sign in there: the keys of S3 or B2, or an SSH key that the
SFTP server knows. They are not in this file. If you built the server yourself, keep
its file release.pem too: the programs on your machines only take updates signed with it.


1. A NEW SERVER

Do not start the old server again. Let its address lead to the new one, which needs
Docker. Before the last line write again what you had changed on the old one, in the
folder respaldo: your own lines in .env, such as RESPALDO_DATA, and
compose.override.yaml, which shows the vault a copy on another disk. For SFTP put the
private key there as offsite.key.

    git clone https://github.com/alecscodes/respaldo.git && cd respaldo
    export RESPALDO_RECOVERY_PASSWORD={password}
{variables}    ./setup.sh {address} --recover {repository}

It gets everything back and starts. The machines go on by themselves, and everybody
signs in as before. More about it: docs/recovery.md, also without Docker.


2. WITHOUT RESPALDO

The copy is a normal restic repository. Get restic from https://restic.net:

{variables}    restic -r {repository} snapshots
    restic -r {repository} restore latest --tag server --target server
    restic -r {repository} restore latest --tag <account>.<app> --target copy
    restic -r copy/apps/<account>.<app> --password-file server/passwords/<account>.<app> snapshots
"#
    )
}

fn indent(lines: &str) -> String {
    lines.lines().map(|line| format!("    {line}\n")).collect()
}
