//! Finds what is worth backing up on this machine. It only looks at files, and runs nothing that it finds.

use crate::database::Database;
use percent_encoding::percent_decode_str;
use reqwest::Url;
use respaldo_protocol::{exactly, is_files, valid_name};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};

/// What can be backed up as one app.
#[derive(Default)]
pub struct Found {
    pub kind: &'static str,
    pub paths: Vec<PathBuf>,
    pub exclude: Vec<String>,
    /// After the name of each part of the backup.
    pub databases: BTreeMap<String, Login>,
}

/// A database, and the text of the private file that opens it.
#[derive(Clone, Debug, PartialEq)]
pub struct Login {
    pub database: Database,
    pub secret: Option<String>,
}

/// Folders that a site makes again by itself. Only what is in them is left out, because many sites need the folder.
const CACHES: [&str; 9] = [
    "storage/framework/cache/data",
    "storage/framework/views",
    "bootstrap/cache",
    "wp-content/cache",
    "wp-content/upgrade",
    ".next/cache",
    ".nuxt",
    ".cache",
    "node_modules/.cache",
];
/// Folders that can be installed again, when one of these files says with which versions.
const PACKAGES: [(&str, &[&str]); 2] = [
    ("node_modules", &["package-lock.json", "yarn.lock", "pnpm-lock.yaml", "bun.lock", "bun.lockb"]),
    ("vendor", &["composer.lock"]),
];

/// Looks at one file or folder.
pub fn look(path: &Path) -> Found {
    let has = |file: &str| path.join(file).exists();
    let kind = if has("artisan") {
        "Laravel"
    } else if has("wp-includes/version.php") || has("wp-config.php") {
        "WordPress"
    } else if has("package.json") {
        "Node"
    } else if ["index.php", "index.html", "public/index.php", "public/index.html"].into_iter().any(has) {
        "Site"
    } else {
        "Files"
    };
    let caches = CACHES.iter().filter(|folder| has(folder)).map(|folder| exactly(&path.join(folder)) + "/*");
    let packages = PACKAGES.iter().filter(|(folder, locks)| has(folder) && locks.iter().any(|lock| has(lock)));
    let exclude = caches.chain(packages.map(|(folder, _)| exactly(&path.join(folder)))).collect();
    // WordPress also takes it from the folder above.
    let wordpress = [path.join("wp-config.php"), path.join("../wp-config.php")];
    let settings = wordpress.iter().filter(|_| kind == "WordPress").find_map(|file| read(file));
    let login = settings
        .and_then(|text| from_wordpress(&text))
        .or_else(|| from_env(path, &env_values(&read(&path.join(".env"))?)));
    let databases = login.map(|login| (part_name(&login.database), login)).into_iter().collect();
    Found { kind, paths: vec![path.into()], exclude, databases }
}

fn read(file: &Path) -> Option<String> {
    fs::read(file).ok().map(|text| String::from_utf8_lossy(&text).into_owned())
}

/// Everything in the usual places of this user and of the system that looks like a site.
pub fn usual_places(home: &Path, system: &Path) -> Vec<Found> {
    let mut candidates = below(home);
    // cPanel has the sites of more domains in folders of the first one, or beside it.
    for folder in ["public_html", "www", "sites", "Sites", "apps", "projects"] {
        candidates.extend(below(&home.join(folder)));
    }
    candidates.extend(below(&home.join("domains")).iter().map(|domain| domain.join("public_html")));
    for folder in ["var/www", "srv", "srv/www"] {
        candidates.extend(below(&system.join(folder)));
    }
    let has_artisan = |public: &Path| public.with_file_name("artisan").exists();
    let mut found = BTreeMap::new();
    for candidate in candidates {
        let Ok(mut real) = candidate.canonicalize() else { continue };
        let mut path = candidate;
        // The public folder of Laravel is only a part of its site.
        if real.ends_with("public") && has_artisan(&real) {
            // Often through another link, such as `current/public`, which leads to another release tomorrow.
            let next = path.read_link().map(|next| path.with_file_name(next)).ok();
            path = next.filter(|next| next.ends_with("public") && has_artisan(next)).unwrap_or_else(|| real.clone());
            path.pop();
            real.pop();
        }
        let site = look(&path);
        // Of a folder and a link to it, the folder.
        if site.kind != "Files" && (path == real || !found.contains_key(&real)) {
            found.insert(real, site);
        }
    }
    let volumes = [home.join(".local/share/docker/volumes"), system.join("var/lib/docker/volumes")];
    for volume in volumes.iter().flat_map(|folder| below(folder)) {
        let name = volume.file_name().unwrap_or_default().to_string_lossy();
        let path = volume.join("_data");
        // A copy of the files of a running database can be damaged, and a volume without a name is not meant to stay.
        let is_database = ["PG_VERSION", "ibdata1", "mysql"].iter().any(|file| path.join(file).exists());
        let is_unnamed = name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !below(&path).is_empty() && !is_database && !is_unnamed {
            found.insert(path.clone(), Found { kind: "Docker", ..look(&path) });
        }
    }
    found.into_values().collect()
}

/// What is in a folder, without the hidden ones. Nothing if this user may not see it.
fn below(folder: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let visible = entries.filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."));
    visible.map(|entry| entry.path()).collect()
}

/// A name for an app, from the name of its folder.
pub fn app_name(path: &Path) -> String {
    const COMMON: [&str; 5] = ["public_html", "html", "htdocs", "public", "_data"];
    let names = path.iter().rev().map(|name| name.to_string_lossy());
    names.into_iter().find(|name| !COMMON.contains(&name.as_ref())).map(|name| valid(&name)).unwrap_or_default()
}

/// The nearest valid name.
fn valid(text: &str) -> String {
    let name: String = text.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let name: String = name.trim_matches('-').chars().take(64).collect();
    if valid_name(&name) { name } else { "app".into() }
}

pub fn part_name(database: &Database) -> String {
    let name = match database {
        Database::Mysql { database, .. } | Database::Postgres { database, .. } => valid(database),
        Database::Sqlite { path } => valid(&path.file_stem().unwrap_or_default().to_string_lossy()),
    };
    if is_files(&name) { "database".into() } else { name }
}

/// The lines of a `.env` file.
fn env_values(text: &str) -> HashMap<String, String> {
    let value = |text: &str| match text.chars().next() {
        Some(quote @ ('"' | '\'')) => {
            let (mut value, mut characters) = (String::new(), text.chars().skip(1));
            while let Some(character) = characters.next().filter(|character| *character != quote) {
                let escaped = quote == '"' && character == '\\';
                value.extend(if escaped { characters.next() } else { Some(character) });
            }
            value
        }
        _ => text.split(" #").next().unwrap_or_default().trim_end().into(),
    };
    let lines = text.lines().map(str::trim).filter(|line| !line.starts_with('#'));
    let pairs = lines.filter_map(|line| line.strip_prefix("export ").unwrap_or(line).split_once('='));
    pairs.map(|(name, text)| (name.trim().into(), value(text.trim()))).collect()
}

fn from_env(folder: &Path, env: &HashMap<String, String>) -> Option<Login> {
    let get = |name: &str| env.get(name).filter(|value| !value.is_empty() && *value != "null").cloned();
    if let Some(url) = get("DATABASE_URL").or_else(|| get("DB_URL")) {
        return from_url(folder, &url);
    }
    let kind = get("DB_CONNECTION")?;
    if kind == "sqlite" {
        return sqlite(folder, &get("DB_DATABASE").unwrap_or_else(|| "database/database.sqlite".into()));
    }
    let server = Server {
        host: get("DB_HOST"),
        port: get("DB_PORT").and_then(|port| port.parse().ok()),
        socket: get("DB_SOCKET"),
        user: get("DB_USERNAME"),
        password: get("DB_PASSWORD"),
    };
    server.login(&kind, get("DB_DATABASE")?)
}

/// Such as `postgres://me:secret@localhost:5432/shop`.
fn from_url(folder: &Path, text: &str) -> Option<Login> {
    if let Some(file) = text.strip_prefix("file:") {
        return sqlite(&folder.join("prisma"), file).or_else(|| sqlite(folder, file));
    }
    let url = Url::parse(text).ok()?;
    let decoded =
        |text: &str| Some(percent_decode_str(text).decode_utf8_lossy().into_owned()).filter(|t| !t.is_empty());
    let server = Server {
        host: url.host_str().map(String::from),
        port: url.port(),
        socket: None,
        user: decoded(url.username()),
        password: url.password().and_then(decoded),
    };
    server.login(url.scheme(), decoded(url.path().trim_start_matches('/'))?)
}

fn sqlite(folder: &Path, file: &str) -> Option<Login> {
    let path = Some(folder.join(file)).filter(|path| path.is_file())?;
    Some(Login { database: Database::Sqlite { path }, secret: None })
}

/// How to reach a database server.
#[derive(Default)]
pub struct Server {
    pub host: Option<String>,
    port: Option<u16>,
    socket: Option<String>,
    pub user: Option<String>,
    pub password: Option<String>,
}

impl Server {
    /// Nothing for a kind that is not known, and for text that no server has: a line break, or a line that MySQL would
    /// cut, could add an option to its file, and with `=` PostgreSQL takes a name for options.
    pub fn login(self, kind: &str, database: String) -> Option<Login> {
        let texts = [&self.host, &self.socket, &self.user, &self.password].into_iter().flatten();
        let is_strange = |text: &String| text.len() > 1000 || text.contains(char::is_control);
        if texts.chain([&database]).any(is_strange) || database.contains(['=', '/']) {
            return None;
        }
        match kind {
            "mysql" | "mariadb" => {
                let port = self.port.map(|port| port.to_string());
                let lines = [("user", self.user), ("password", self.password), ("host", self.host)];
                let lines = lines.into_iter().chain([("port", port), ("socket", self.socket)]);
                let quoted = |value: String| format!("\"{}\"", value.replace('\\', r"\\").replace('"', "\\\""));
                let lines = lines.filter_map(|(name, value)| Some(format!("{name} = {}\n", quoted(value?))));
                let secret = Some(format!("[client]\n{}", lines.collect::<String>()));
                Some(Login { database: Database::Mysql { database, options_file: None }, secret })
            }
            "pgsql" | "postgres" | "postgresql" => {
                let quoted = |password: String| password.replace('\\', r"\\").replace(':', r"\:");
                let secret = self.password.map(|password| format!("*:*:*:*:{}\n", quoted(password)));
                let (host, port, user) = (self.host, self.port, self.user);
                Some(Login { database: Database::Postgres { database, host, port, user, password_file: None }, secret })
            }
            _ => None,
        }
    }
}

fn from_wordpress(text: &str) -> Option<Login> {
    let get = |name| constant(text, name).filter(|value| !value.is_empty());
    let host = get("DB_HOST").unwrap_or_default();
    // Such as `localhost:3307` or `localhost:/run/mysql.sock`. An IPv6 address has more colons.
    let (host, end) = match host.rsplit_once(':') {
        Some((name, end)) if !name.contains(':') || name.ends_with(']') => (name, end),
        _ => (host.as_str(), ""),
    };
    let host = host.trim_matches(['[', ']']);
    let server = Server {
        host: Some(host.into()).filter(|host: &String| !host.is_empty()),
        port: end.parse().ok(),
        socket: Some(end.into()).filter(|end: &String| end.starts_with('/')),
        user: get("DB_USER"),
        password: get("DB_PASSWORD"),
    };
    server.login("mysql", get("DB_NAME")?)
}

/// The text in `define( 'DB_NAME', 'shop' );`. Nothing if PHP would have to work it out.
fn constant(text: &str, name: &str) -> Option<String> {
    let mut lines = text.lines().map(str::trim_start).filter_map(|line| line.strip_prefix("define"));
    lines.find_map(|line| {
        let (found, rest) = php_text(line.trim_start().strip_prefix('(')?)?;
        let (value, _) = php_text(rest.trim_start().strip_prefix(',')?)?;
        (found == name).then_some(value)
    })
}

/// A text in quotes at the start, and what follows it.
fn php_text(text: &str) -> Option<(String, &str)> {
    let text = text.trim_start();
    let quote = text.chars().next().filter(|quote| ['\'', '"'].contains(quote))?;
    let (mut value, mut characters) = (String::new(), text.char_indices().skip(1).peekable());
    while let Some((position, character)) = characters.next() {
        if character == quote {
            return Some((value, &text[position + 1..]));
        }
        // Only these two are escapes in both kinds of quotes.
        let escaped = characters.next_if(|(_, next)| character == '\\' && [quote, '\\'].contains(next));
        value.push(escaped.map_or(character, |(_, next)| next));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("respaldo-{name}-{}", std::process::id()));
        for (file, text) in files {
            let file = folder.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        folder.canonicalize().unwrap()
    }

    fn mysql(secret: &str) -> Option<Login> {
        let database = Database::Mysql { database: "shop".into(), options_file: None };
        Some(Login { database, secret: Some(format!("[client]\n{secret}")) })
    }

    #[test]
    fn an_env_file_is_read_as_text() {
        let text = "# DB_HOST=no\nDB_HOST=127.0.0.1 # here\nexport DB_PORT = 3307\nDB_CONNECTION=mysql\nDB_DATABASE='shop'\n\
                    DB_USERNAME=\"me\"\nDB_PASSWORD=\"a \\\"b\\\\ #c'\"\nEMPTY=\nCODE=$(rm -rf /)\n";
        let env = env_values(text);
        assert_eq!((env["CODE"].as_str(), env["EMPTY"].as_str()), ("$(rm -rf /)", ""));
        let secret = "user = \"me\"\npassword = \"a \\\"b\\\\ #c'\"\nhost = \"127.0.0.1\"\nport = \"3307\"\n";
        assert_eq!(from_env(Path::new("/"), &env), mysql(secret));
        assert_eq!(from_env(Path::new("/"), &env_values("DB_CONNECTION=sqlsrv\nDB_DATABASE=shop")), None);
        assert_eq!(from_env(Path::new("/"), &env_values("APP_NAME=x")), None);
    }

    #[test]
    fn a_database_can_be_an_address() {
        let login =
            from_url(Path::new("/"), "postgresql://me:p%40ss%3A%5C+1@db.local:5433/shop?schema=public").unwrap();
        let (host, port, user) = (Some("db.local".into()), Some(5433), Some("me".into()));
        let database = Database::Postgres { database: "shop".into(), host, port, user, password_file: None };
        assert_eq!(login, Login { database, secret: Some("*:*:*:*:p@ss\\:\\\\+1\n".into()) });
        assert_eq!(from_url(Path::new("/"), "redis://localhost/1"), None);
        assert!(from_url(Path::new("/"), "mysql://me:x@localhost/shop").is_some());
        for strange in ["me:x%22%0Aplugin-dir=y@localhost/shop", "me:x%00@localhost/shop", "me:x@localhost/host%3Dy"] {
            assert_eq!(from_url(Path::new("/"), &format!("mysql://{strange}")), None, "{strange}");
        }
        let long = format!("postgres://me:{}@localhost/shop", "x".repeat(1001));
        assert_eq!(from_url(Path::new("/"), &long), None);
    }

    #[test]
    fn wp_config_is_read_as_text() {
        let text = r#"<?php
// define( 'DB_NAME', 'old' );
define( 'DB_NAME', 'shop' ); define('X', 'y');
define("DB_USER","me");
define( 'DB_PASSWORD', 'it\'s "\\" $x' );
define( 'DB_HOST', 'localhost:/run/mysql.sock' );
$table_prefix = 'wp_';"#;
        let secret =
            "user = \"me\"\npassword = \"it's \\\"\\\\\\\" $x\"\nhost = \"localhost\"\nsocket = \"/run/mysql.sock\"\n";
        assert_eq!(from_wordpress(text), mysql(secret));
        let port = "define('DB_NAME', 'shop');\ndefine('DB_HOST', '[::1]:3307');";
        assert_eq!(from_wordpress(port), mysql("host = \"::1\"\nport = \"3307\"\n"));
        assert_eq!(from_wordpress("define('DB_NAME', getenv('DB_NAME'));"), None);
    }

    #[test]
    fn packages_are_only_left_out_with_a_lock_file() {
        let files = [("artisan", ""), (".env", "DB_CONNECTION=sqlite"), ("database/database.sqlite", "")];
        let folders =
            [("vendor/x", ""), ("node_modules/x", ""), ("composer.lock", ""), ("storage/framework/views/x", "")];
        let site = folder("detect-laravel", &[&files[..], &folders].concat());
        let found = look(&site);
        let path = site.join("database/database.sqlite");
        assert_eq!((found.kind, found.databases["database"].database.clone()), ("Laravel", Database::Sqlite { path }));
        let below = |end: &str| format!("{}/{end}", exactly(&site));
        assert_eq!(found.exclude, [below("storage/framework/views/*"), below("vendor")]);
        fs::remove_dir_all(site).unwrap();
    }

    #[test]
    fn the_usual_places_are_searched_without_doubles() {
        let base = folder(
            "detect-places",
            &[
                ("home/public_html/index.php", ""),
                ("home/public_html/blog.com/wp-config.php", ""),
                ("home/public_html/images/x.png", ""),
                ("home/shop/artisan", ""),
                ("home/shop/public/index.php", ""),
                ("home/domains/a.org/public_html/index.html", ""),
                ("home/.hidden/index.php", ""),
                ("home/documents/x.txt", ""),
                ("var/www/app/package.json", ""),
                ("else/artisan", ""),
                ("else/public/index.php", ""),
                ("releases/7/artisan", ""),
                ("releases/7/public/index.php", ""),
                ("sites/7/index.php", ""),
                ("var/lib/docker/volumes/uploads/_data/x", ""),
                ("var/lib/docker/volumes/db/_data/PG_VERSION", ""),
            ],
        );
        let home = base.join("home");
        let link = |to: &str, name: &str| std::os::unix::fs::symlink(to, base.join(name)).unwrap();
        link("public_html", "home/www");
        link("shop/public", "home/shop.com");
        // The next release is another folder, so the link is what has to be backed up.
        link("releases/7", "current");
        link("../current/public", "home/new.org");
        link("../../sites/7", "var/www/live");
        // The folder above a link is not always the one of the site.
        link("else/public", "public");
        link("../public", "home/shop.net");
        let found: Vec<_> = usual_places(&home, &base)
            .iter()
            .map(|found| (found.kind, found.paths[0].strip_prefix(&base).unwrap().display().to_string()))
            .collect();
        let expected = [
            ("Laravel", "else"),
            ("Site", "home/domains/a.org/public_html"),
            ("Site", "home/public_html"),
            ("WordPress", "home/public_html/blog.com"),
            ("Laravel", "home/shop"),
            ("Laravel", "home/../current"),
            ("Site", "var/www/live"),
            ("Docker", "var/lib/docker/volumes/uploads/_data"),
            ("Node", "var/www/app"),
        ];
        assert_eq!(found, expected.map(|(kind, path)| (kind, path.to_string())));
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_folder_gives_a_valid_name() {
        for (path, name) in [
            ("/home/me/My Shop.com", "my-shop-com"),
            ("/home/me/public_html", "me"),
            ("/var/www/html", "www"),
            ("/var/lib/docker/volumes/up_loads/_data", "up-loads"),
            ("/", "app"),
        ] {
            assert_eq!(app_name(Path::new(path)), name);
        }
        assert_eq!(part_name(&Database::Sqlite { path: "/x/files.db".into() }), "database");
    }
}
