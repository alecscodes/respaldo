//! The backups the vault has confirmed, one file per app. What is not here does not count as a backup.

use crate::{
    Res, Vault, io,
    retention::{Policy, surplus},
    settings::NO_APP,
    space::Notice,
    store,
};
use anyhow::{Context, ensure};
use axum::http::StatusCode;
use respaldo_protocol::{Backup, Clock, Finish, Trashed, TrashedBy, account};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::Mutex;

const VERSION: u32 = 1;
/// Why a backup is in [`Book::upheavals`] that could not be compared. The text goes on after "in backup 3".
const UNLISTED: &str = "the files cannot be listed";
const TRASH_MS: u64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    version: u32,
    /// The number for the next run. Each one gets its own, also when it is cut short, so that a late machine
    /// cannot finish the run of another one.
    pub next: u64,
    pub backups: Vec<Backup>,
    /// The last backup of each machine, also after it was deleted.
    last: BTreeMap<String, u64>,
    /// Machines whose key may be copied: the number of the backup that they did not know. It stays until
    /// the owner has looked at it.
    pub suspects: BTreeMap<String, u64>,
    /// Snapshots on disk that belong to no backup, and their age in milliseconds: from a run that was cut
    /// short, or from a backup that has left the trash.
    loose: HashMap<String, u64>,
    /// What the owner has decided about this app. Here and not in the settings of the vault, so that a cleaning
    /// and a change never see one half of the other.
    pub choice: Choice,
    /// Machines that the owner asked for a backup now.
    pub asked: BTreeSet<String>,
    /// Closed to its machines. Its data goes after 7 days.
    pub removed: bool,
    /// Until this has passed, the trash is not emptied early, whatever the space. See [`Self::hold`].
    hold_ms: u64,
    /// Uploads from a browser that are not complete yet.
    pub uploads: BTreeMap<String, Upload>,
    /// What a daily check found, until it is right again.
    pub damage: Option<Damage>,
    /// The backups in which most files were gone or different, and what was wrong with them. Until the owner accepts it.
    pub upheavals: BTreeMap<u64, String>,
    /// The newest backup of each machine that was compared with the one before it.
    pub compared: BTreeMap<String, u64>,
    /// The backups whose files cannot be listed, and the owner has accepted it.
    #[serde(default)]
    pub unlisted: BTreeSet<u64>,
    /// How many daily checks are done, and when the last one was.
    pub checks: u64,
    pub checked_ms: Option<u64>,
    /// How long ago the owner removed the app.
    pub removed_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Damage {
    /// What restic says.
    pub text: String,
    /// The files of the repository that were damaged, also those that are taken out by now.
    pub files: BTreeSet<String>,
    /// The backups that need the damaged files, with one of the files in them.
    pub backups: BTreeMap<u64, String>,
    /// The owner knows, and old backups are deleted again.
    pub accepted: bool,
}

/// What an upload already has in the repository.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Upload {
    /// The snapshot of each finished step.
    pub done: Vec<String>,
    /// How long ago the last one was finished. After 7 days the upload is given up.
    pub idle_ms: u64,
}

/// The policy and the limit may be empty, for those of the server.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub retention: Option<Policy>,
    /// How much its backups may use.
    pub limit_mb: Option<u64>,
    /// When its machines back it up.
    pub at: Vec<Clock>,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            version: VERSION,
            next: 1,
            backups: vec![],
            last: BTreeMap::new(),
            suspects: BTreeMap::new(),
            loose: HashMap::new(),
            choice: Choice::default(),
            asked: BTreeSet::new(),
            removed: false,
            hold_ms: 0,
            uploads: BTreeMap::new(),
            damage: None,
            upheavals: BTreeMap::new(),
            compared: BTreeMap::new(),
            unlisted: BTreeSet::new(),
            checks: 0,
            checked_ms: None,
            removed_ms: 0,
        }
    }
}

impl Book {
    pub fn add(&mut self, backup: Backup) {
        self.last.insert(backup.machine.clone(), backup.number);
        self.backups.push(backup);
    }

    /// A machine that does not know its last backup did not make it, or it was reinstalled.
    pub fn check_last(&mut self, machine: &str, known: &[u64]) {
        if let Some(last) = self.last.get(machine).filter(|last| !known.contains(last)) {
            self.suspects.insert(machine.into(), *last);
        }
    }

    /// The owner has let this machine in with a new key, so that it does not know its last backup is no alarm.
    pub fn welcome(&mut self, machine: &str) {
        self.last.remove(machine);
        self.suspects.remove(machine);
    }

    /// Nothing is deleted now, because the old backups may be the only good ones.
    pub fn frozen(&self) -> bool {
        self.why_frozen().next().is_some()
    }

    fn why_frozen(&self) -> impl Iterator<Item = Notice> {
        let damage = self.damage.as_ref().filter(|damage| !damage.accepted).map(|Damage { text, backups, .. }| {
            let which = backups.last_key_value().map(|(_, file)| {
                let numbers: Vec<String> = backups.keys().map(u64::to_string).collect();
                format!(" that backup {} needs, for example for {file}", numbers.join(", "))
            });
            let which = which.unwrap_or_default();
            Notice {
                kind: "damaged",
                text: format!(
                    "the disk of the server has damaged data{which}: {text}. The next backup sends again what is \
                     still on the machine. Nothing is deleted until this is right again, or until you accept it. \
                     Also then, no space becomes free before these backups are gone"
                ),
            }
        });
        let upheavals: Vec<String> =
            self.upheavals.iter().map(|(number, text)| format!("in backup {number} {text}")).collect();
        let upheavals = (!upheavals.is_empty()).then(|| Notice {
            kind: "many-changes",
            text: format!(
                "{}. If this is not what you expect, look at the machine. Nothing is deleted until you accept it",
                upheavals.join(", and ")
            ),
        });
        damage.into_iter().chain(upheavals)
    }

    /// Notes what was different in a backup, once. The backups of each machine come in their order.
    pub fn was_compared(&mut self, machine: String, number: u64, upheaval: Option<String>) {
        let is_listed_now = self.upheavals.get(&number).is_some_and(|text| text == UNLISTED);
        let last = self.compared.entry(machine).or_default();
        if is_listed_now || number > *last {
            *last = number.max(*last);
            self.upheavals.remove(&number);
            self.upheavals.extend(upheaval.map(|text| (number, text)));
        }
    }

    /// Without its files nobody can see if a machine was broken into, so that is for the owner to decide too.
    pub fn was_not_listed(&mut self, machine: String, number: u64) {
        if !self.unlisted.contains(&number) {
            // Also one that was listed before, when the whole list is made again.
            self.upheavals.insert(number, UNLISTED.into());
            let last = self.compared.entry(machine).or_default();
            *last = number.max(*last);
        }
    }

    /// Restic does not delete data while a backup is there that has lost some.
    pub fn is_missing_data(&self) -> bool {
        let is_there = |number: &u64| self.backups.iter().any(|backup| backup.number == *number);
        self.damage.as_ref().is_some_and(|damage| damage.backups.keys().any(is_there))
    }

    /// The owner has seen why nothing is deleted.
    pub fn accept(&mut self) {
        if let Some(damage) = &mut self.damage {
            damage.accepted = true;
        }
        let all = std::mem::take(&mut self.upheavals);
        self.unlisted.extend(all.into_iter().filter(|(_, text)| text == UNLISTED).map(|(number, _)| number));
    }

    /// What the owner should know.
    pub fn notices(&self) -> Vec<Notice> {
        let suspects: Vec<String> = self.suspects.iter().map(|(m, n)| format!("{m} (backup {n})")).collect();
        let copied_key = (!suspects.is_empty()).then(|| Notice {
            kind: "copied-key",
            text: format!(
                "someone else may have the key of {}: the machine did not know the last backup made with it. If you \
                 did not reinstall or restore the machine, give it a new key",
                suspects.join(", ")
            ),
        });
        copied_key.into_iter().chain(self.why_frozen()).collect()
    }

    /// `default` is the policy and the limit of the server.
    pub fn choose(&mut self, choice: Choice, default: (Policy, Option<u64>)) {
        let policy = |choice: &Choice| choice.retention.unwrap_or(default.0);
        let limit = |choice: &Choice| choice.limit_mb.or(default.1).unwrap_or(u64::MAX);
        if policy(&self.choice).keeps_more_than(&policy(&choice)) || limit(&choice) < limit(&self.choice) {
            self.hold();
        }
        self.choice = choice;
    }

    /// Closes the app to its machines.
    pub fn remove(&mut self) {
        (self.removed, self.removed_ms) = (true, 0);
    }

    pub fn bring_back(&mut self) -> Res<()> {
        if self.removed_ms >= TRASH_MS {
            return Err((StatusCode::CONFLICT, "it was removed 7 days ago, and is being deleted now"));
        }
        self.removed = false;
        Ok(())
    }

    /// After 7 days nothing of a removed app is needed. Returns true when that is so.
    pub fn bury(&mut self, passed: Duration) -> bool {
        self.removed_ms += passed.as_millis() as u64;
        let over = self.removed && self.removed_ms >= TRASH_MS;
        if over {
            // With backups in it and without their data the vault would not start.
            self.backups.clear();
            self.uploads.clear();
        }
        over
    }

    /// Gives the owner the full 7 days to notice that less is kept. Without this, a low limit and a short
    /// retention together would delete backups within the hour, and somebody who got into the panel could do that.
    pub fn hold(&mut self) {
        self.hold_ms = TRASH_MS;
    }

    /// The owner needs the space now, and is on the server itself.
    pub fn release(&mut self) {
        self.hold_ms = 0;
    }

    /// Moves to the trash what the policy no longer needs, and out of it what was there for 7 days. To
    /// make room, what the policy put there does not wait. What the owner put there always does.
    /// Returns the numbers of both. `snapshots` are those on disk.
    pub fn clean(
        &mut self,
        policy: Policy,
        passed: Duration,
        snapshots: Vec<String>,
        make_room: bool,
    ) -> (Vec<u64>, Vec<u64>) {
        if self.frozen() {
            return (vec![], vec![]);
        }
        let passed = passed.as_millis() as u64;
        self.hold_ms = self.hold_ms.saturating_sub(passed);
        let make_room = make_room && self.hold_ms == 0;
        let surplus = surplus(&self.backups, policy);
        let (mut added, mut gone) = (vec![], vec![]);
        for backup in &mut self.backups {
            let needed = !surplus.contains(&backup.number);
            backup.trashed = match backup.trashed.take() {
                // The policy may have changed, or the owner deleted others.
                Some(Trashed { by: TrashedBy::Retention, .. }) if needed => None,
                None if needed => None,
                None => {
                    added.push(backup.number);
                    Some(Trashed { age_ms: 0, by: TrashedBy::Retention })
                }
                Some(trashed) => Some(Trashed { age_ms: trashed.age_ms + passed, ..trashed }),
            };
            let done = |t: &Trashed| t.age_ms >= TRASH_MS || make_room && t.by == TrashedBy::Retention;
            if backup.trashed.as_ref().is_some_and(done) {
                gone.push(backup.number);
            }
        }
        for backup in self.backups.extract_if(.., |b| gone.contains(&b.number)) {
            self.loose.extend(parts_of(&backup).into_values().map(|id| (id, TRASH_MS)));
        }
        self.uploads.values_mut().for_each(|upload| upload.idle_ms += passed);
        self.uploads.retain(|_, upload| upload.idle_ms < TRASH_MS);
        self.loose.values_mut().for_each(|age| *age = age.saturating_add(passed));
        for id in snapshots {
            self.loose.entry(id).or_insert(0);
        }
        let used = self.used();
        self.loose.retain(|id, _| !used.contains(id));
        (added, gone)
    }

    /// The snapshots that belong to something.
    pub fn used(&self) -> HashSet<String> {
        let uploads = self.uploads.values().flat_map(|upload| upload.done.iter().cloned());
        self.backups.iter().flat_map(|backup| parts_of(backup).into_values()).chain(uploads).collect()
    }

    /// The snapshots that can be deleted.
    pub fn expired(&self) -> Vec<String> {
        // One can have been confirmed since the last cleaning.
        let used = self.used();
        let is_over = |(id, age): &(&String, &u64)| **age >= TRASH_MS && !used.contains(*id);
        self.loose.iter().filter(is_over).map(|(id, _)| id.clone()).collect()
    }

    pub fn deleted(&mut self, snapshots: &[String]) {
        self.loose.retain(|id, _| !snapshots.contains(id));
    }

    /// Takes a backup out of the trash for good, at the next cleaning.
    pub fn delete(&mut self, number: u64) -> Res<()> {
        match &mut self.find(number)?.trashed {
            Some(trashed) => trashed.age_ms = TRASH_MS,
            None => return Err((StatusCode::CONFLICT, "only a backup in the trash can be deleted")),
        }
        Ok(())
    }

    /// Machines may do this too. Only the owner can undo it.
    pub fn keep(&mut self, number: u64) -> Res<()> {
        let backup = self.find(number)?;
        if backup.trashed.is_some() {
            return Err((StatusCode::CONFLICT, "this backup is in the trash"));
        }
        backup.keep = true;
        Ok(())
    }

    pub fn find(&mut self, number: u64) -> Res<&mut Backup> {
        self.backups.iter_mut().find(|b| b.number == number).ok_or((StatusCode::NOT_FOUND, "there is no such backup"))
    }

    /// About how many bytes of memory it needs. A machine decides how long the text of its backups is.
    fn weight(&self) -> usize {
        self.backups.iter().map(|backup| 500 + backup.proof.body.len()).sum::<usize>() + 200 * self.loose.len()
    }

    async fn save(&self, data: &Path, app: &str) -> std::io::Result<()> {
        store::replace(&path(data, app), &serde_json::to_vec(self)?).await
    }
}

fn parts_of(backup: &Backup) -> BTreeMap<String, String> {
    Finish::parse(&backup.proof.body).expect("checked when it was confirmed").parts
}

/// The book of an app as it goes into the off-site copy.
pub fn copy_of_book(data: &Path, app: &str) -> PathBuf {
    data.join("offsite").join(format!("{app}.json"))
}

/// Puts the book of an app in place after it came back from the off-site copy.
pub fn take_over(data: &Path, app: &str) -> anyhow::Result<()> {
    let mut book: Book = serde_json::from_slice(&std::fs::read(copy_of_book(data, app))?)?;
    // Machines may have made backups after this copy, and signed their numbers.
    book.next += 1000;
    book.last.clear();
    // Their pieces were not copied.
    book.uploads.clear();
    book.checked_ms = None;
    std::fs::create_dir_all(data.join("state"))?;
    // It is not in the copy, and without it machines cannot begin.
    std::fs::create_dir_all(data.join("apps").join(app).join("locks"))?;
    Ok(std::fs::write(path(data, app), serde_json::to_vec(&book)?)?)
}

#[derive(Clone, Debug)]
pub struct Held {
    pub number: u64,
    pub keep: bool,
    pub trashed: bool,
    pub machine: String,
    /// The snapshot of each part.
    pub parts: BTreeMap<String, String>,
}

/// For [`Registry::change`], when nothing can go wrong.
pub fn sure(change: impl FnOnce(&mut Book)) -> impl FnOnce(&mut Book) -> Res<()> {
    |book| {
        change(book);
        Ok(())
    }
}

/// Every change goes through this lock, so that two of them never write the same file at once.
pub struct Registry(Mutex<HashMap<String, Book>>);

fn path(data: &Path, app: &str) -> PathBuf {
    data.join("state").join(format!("{app}.json"))
}

impl Registry {
    pub fn load<'a>(data: &Path, apps: impl Iterator<Item = &'a String>) -> anyhow::Result<Self> {
        let mut books = HashMap::new();
        for app in apps {
            let (path, repo) = (path(data, app), data.join("apps").join(app));
            let set_up = repo.join("data").exists();
            let book: Book = match std::fs::read(&path) {
                Ok(text) => serde_json::from_slice(&text).with_context(|| format!("{} is damaged", path.display()))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && !set_up => Book::default(),
                Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
            };
            ensure!(book.version == VERSION, "{} was written by another version of the vault", path.display());
            let readable = |b: &Backup| Finish::parse(&b.proof.body).is_some();
            ensure!(book.backups.iter().all(readable), "{} is damaged", path.display());
            // Going on with an empty folder, such as a disk that is not mounted, would start all over in it.
            let empty = book.used().is_empty();
            ensure!(set_up || empty, "{} is missing, but it had backups", repo.display());
            books.insert(app.clone(), book);
        }
        Ok(Self(Mutex::new(books)))
    }

    /// Looks something up in the book of an app.
    pub async fn read<T>(&self, app: &str, read: impl FnOnce(&Book) -> T) -> Res<T> {
        self.0.lock().await.get(app).map(read).ok_or(NO_APP)
    }

    /// Keeps the books of an account so small that they fit in memory. That is room for some 50000 backups.
    pub async fn require_room(&self, app: &str) -> Res<()> {
        const MOST: usize = 32 << 20;
        let books = self.0.lock().await;
        let own = books.iter().filter(|(id, _)| account(id) == account(app));
        if own.map(|(_, book)| book.weight()).sum::<usize>() > MOST {
            return Err((StatusCode::INSUFFICIENT_STORAGE, "this account has too many backups. Keep fewer of them"));
        }
        Ok(())
    }

    /// The backups that take up space.
    pub async fn held(&self, app: &str) -> Res<Vec<Held>> {
        let held = |b: &Backup| Held {
            number: b.number,
            keep: b.keep,
            trashed: b.trashed.is_some(),
            machine: b.machine.clone(),
            parts: parts_of(b),
        };
        self.read(app, |book| book.backups.iter().map(held).collect()).await
    }

    /// Writes the empty book of a new app. From then on a missing file means that something is wrong.
    pub async fn create(&self, data: &Path, app: &str) -> Res<()> {
        self.0.lock().await.entry(app.into()).or_default().save(data, app).await.map_err(io)
    }

    /// Forgets an app whose backups are gone.
    pub async fn remove(&self, data: &Path, app: &str) -> std::io::Result<()> {
        let mut books = self.0.lock().await;
        books.remove(app);
        store::remove(&path(data, app)).await
    }

    /// Changes the book of an app, on disk first. If `change` fails, nothing changes.
    pub async fn change<T>(&self, vault: &Vault, app: &str, change: impl FnOnce(&mut Book) -> Res<T>) -> Res<T> {
        let mut books = self.0.lock().await;
        let book = books.get_mut(app).ok_or(NO_APP)?;
        let mut changed = book.clone();
        let result = change(&mut changed)?;
        if changed != *book {
            vault.require_same_folder();
            changed.save(&vault.data, app).await.map_err(io)?;
            *book = changed;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use respaldo_protocol::Proof;

    const HOUR: Duration = Duration::from_secs(60 * 60);

    fn id(n: u64) -> String {
        format!("{n:064x}")
    }

    /// Backups 1 to `count`, one a day.
    fn book(count: u64) -> Book {
        let mut book = Book::default();
        for n in 1..=count {
            let body = format!(r#"{{"number":1,"parts":{{"files":"{}"}},"warnings":false}}"#, id(n));
            let proof = Proof { time_ms: 0, nonce: String::new(), signature: String::new(), body };
            let time_ms = n * 24 * 60 * 60 * 1000;
            book.add(Backup { number: n, time_ms, machine: "m1".into(), keep: false, trashed: None, proof });
        }
        book
    }

    #[test]
    fn a_backup_is_deleted_after_7_days_in_the_trash() {
        let mut book = book(9);
        let on_disk = || (1..=9).map(id).collect();
        let policy = Policy::default();
        // Day 3 is Sunday 4 January 1970, so week 1 keeps it, and 9 days keep 3 to 9.
        assert_eq!(book.clean(policy, HOUR, on_disk(), false), (vec![1, 2], vec![]));
        for _ in 0..7 * 24 - 1 {
            assert_eq!(book.clean(policy, HOUR, on_disk(), false), (vec![], vec![]));
        }
        assert_eq!(book.expired(), Vec::<String>::new());
        assert_eq!(book.clean(policy, HOUR, on_disk(), false), (vec![], vec![1, 2]));
        let mut expired = book.expired();
        expired.sort();
        assert_eq!(expired, [id(1), id(2)]);
        book.deleted(&expired);
        assert_eq!(book.expired(), Vec::<String>::new());
    }

    #[test]
    fn nothing_is_deleted_until_the_owner_accepts_what_happened() {
        let damage =
            Some(Damage { text: "pack 1".into(), backups: [(3, "/a.txt".into())].into(), ..Damage::default() });
        let upheavals = || [(8, "half is gone".into()), (9, "the rest is gone".into())].into();
        let cases = [
            (Book { damage: damage.clone(), ..book(9) }, vec!["damaged"]),
            (Book { upheavals: upheavals(), ..book(9) }, vec!["many-changes"]),
            (Book { damage, upheavals: upheavals(), ..book(9) }, vec!["damaged", "many-changes"]),
        ];
        for (mut book, kinds) in cases {
            let on_disk = || (1..=9).map(id).collect();
            assert_eq!(book.clean(Policy::default(), HOUR, on_disk(), true), (vec![], vec![]));
            // The owner cannot accept what they were not told.
            assert_eq!(book.notices().iter().map(|notice| notice.kind).collect::<Vec<_>>(), kinds);
            book.accept();
            assert_eq!(book.notices(), []);
            assert_eq!(book.clean(Policy::default(), HOUR, on_disk(), false).0, [1, 2]);
        }
    }

    #[test]
    fn what_was_different_is_noted_once_for_each_machine() {
        let mut book = book(4);
        let mut compare = |machine: &str, number| book.was_compared(machine.into(), number, Some("gone".into()));
        // The files of backup 2 could not be read the first time.
        compare("m2", 3);
        compare("m1", 2);
        assert_eq!(book.upheavals.keys().copied().collect::<Vec<_>>(), [2, 3]);
        book.accept();
        book.was_compared("m1".into(), 2, Some("gone".into()));
        assert_eq!(book.upheavals, BTreeMap::new());
    }

    #[test]
    fn a_backup_that_cannot_be_listed_is_an_alarm_until_it_is_listed_or_accepted() {
        let mut book = book(4);
        book.was_not_listed("m1".into(), 2);
        assert!(book.frozen());
        book.was_compared("m1".into(), 2, None);
        assert!(!book.frozen() && book.unlisted.is_empty());

        book.was_not_listed("m1".into(), 3);
        book.was_compared("m2".into(), 4, Some("gone".into()));
        book.accept();
        book.was_not_listed("m1".into(), 3);
        assert!(!book.frozen(), "it is said once");
        assert_eq!(book.unlisted, [3].into());

        // The list is made again, and now an older one is a problem.
        book.was_not_listed("m1".into(), 2);
        assert!(book.frozen());
        book.was_compared("m1".into(), 2, None);
        book.was_compared("m1".into(), 3, Some("gone".into()));
        assert!(!book.frozen(), "what came after it was compared before");
    }

    #[test]
    fn data_is_missing_until_the_last_backup_that_needs_it_is_gone() {
        let mut book = book(2);
        assert!(!book.is_missing_data());
        book.damage = Some(Damage { backups: [(1, "/a".into()), (7, "/a".into())].into(), ..Damage::default() });
        assert!(book.is_missing_data());
        book.backups.retain(|backup| backup.number != 1);
        assert!(!book.is_missing_data());
    }

    #[test]
    fn a_new_server_gives_no_number_twice_and_forgets_what_was_not_copied() {
        let data = std::env::temp_dir().join(format!("respaldo-take-over-{}", std::process::id()));
        std::fs::create_dir_all(data.join("offsite")).unwrap();
        let mut old = book(2);
        old.uploads.insert("half".into(), Upload::default());
        old.checked_ms = Some(1);
        std::fs::write(data.join("offsite/site.json"), serde_json::to_vec(&old).unwrap()).unwrap();
        take_over(&data, "site").unwrap();
        let new: serde_json::Value = serde_json::from_slice(&std::fs::read(path(&data, "site")).unwrap()).unwrap();
        std::fs::remove_dir_all(&data).unwrap();
        let expected =
            Book { next: old.next + 1000, uploads: BTreeMap::new(), last: BTreeMap::new(), checked_ms: None, ..old };
        assert_eq!(new, serde_json::to_value(expected).unwrap());
    }

    #[test]
    fn a_snapshot_without_a_backup_is_deleted_after_7_days() {
        let (mut book, policy) = (book(1), Policy::default());
        let on_disk = || vec![id(1), id(50)];
        for _ in 0..=7 * 24 {
            assert_eq!(book.expired(), Vec::<String>::new());
            book.clean(policy, HOUR, on_disk(), false);
        }
        assert_eq!(book.expired(), [id(50)]);
    }

    #[test]
    fn an_upload_that_nobody_goes_on_with_is_given_up_after_7_days() {
        let (mut book, policy) = (book(1), Policy::default());
        let on_disk = || vec![id(1), id(50)];
        book.uploads.insert("idle".into(), Upload { done: vec![id(50)], idle_ms: 0 });
        for _ in 0..7 * 24 - 1 {
            book.clean(policy, HOUR, on_disk(), false);
        }
        assert!(book.uploads.contains_key("idle") && book.loose.is_empty(), "its snapshot belongs to something");
        book.clean(policy, HOUR, on_disk(), false);
        assert!(book.uploads.is_empty());
        assert_eq!(book.expired(), Vec::<String>::new());
        book.clean(policy, 7 * 24 * HOUR, on_disk(), false);
        assert_eq!(book.expired(), [id(50)]);
    }

    #[test]
    fn a_snapshot_that_is_confirmed_late_stays() {
        let (mut book, policy) = (book(1), Policy::default());
        book.clean(policy, HOUR, vec![id(1), id(2)], false);
        book.add(super::tests::book(2).backups.remove(1));
        book.clean(policy, 1000 * HOUR, vec![id(1), id(2)], false);
        assert_eq!(book.expired(), Vec::<String>::new());

        for _ in 0..2 {
            book.clean(policy, 1000 * HOUR, vec![id(1), id(2), id(3)], false);
        }
        assert_eq!(book.expired(), [id(3)]);
        book.add(super::tests::book(3).backups.remove(2));
        assert_eq!(book.expired(), Vec::<String>::new(), "also after the cleaning that gave it up");
    }

    #[test]
    fn to_make_room_only_the_trash_of_the_policy_goes_early() {
        let mut book = book(9);
        book.backups[4].trashed = Some(Trashed { age_ms: 0, by: TrashedBy::Owner });
        let on_disk = (1..=9).map(id).collect();
        assert_eq!(book.clean(Policy::default(), HOUR, on_disk, true), (vec![1], vec![1]));
        assert_eq!(book.expired(), [id(1)]);
        assert!(book.backups.iter().any(|b| b.number == 5));
    }

    #[test]
    fn after_the_owner_keeps_less_nothing_goes_early_for_7_days() {
        let default = (Policy::default(), Some(100));
        let choice = |retention: &str, limit_mb| Choice {
            retention: serde_json::from_str(retention).unwrap(),
            limit_mb,
            at: vec![],
        };
        let less = r#"{"daily":6,"weekly":9,"monthly":9}"#;
        let more = r#"{"daily":7,"weekly":4,"monthly":7}"#;
        for (retention, limit_mb, held) in [
            ("null", None, false),
            ("null", Some(99), true),
            ("null", Some(101), false),
            (less, None, true),
            (more, None, false),
        ] {
            let mut book = book(9);
            book.choose(choice(retention, limit_mb), default);
            assert_eq!(book.hold_ms > 0, held, "{retention} {limit_mb:?}");
        }
        let (mut book, on_disk) = (book(9), || (1..=9).map(id).collect());
        book.choose(choice("null", Some(1)), default);
        for _ in 0..7 * 24 - 1 {
            assert_eq!(book.clean(Policy::default(), HOUR, on_disk(), true).1, Vec::<u64>::new());
        }
        assert_eq!(book.clean(Policy::default(), HOUR, on_disk(), true).1, [1, 2]);
    }

    #[test]
    fn a_removed_app_is_deleted_after_7_days_unless_it_comes_back() {
        let mut book = book(1);
        book.remove();
        assert!(!book.bury(6 * 24 * HOUR));
        book.bring_back().unwrap();
        assert!(!book.bury(24 * HOUR) && book.backups.len() == 1);
        book.remove();
        assert!(!book.bury(7 * 24 * HOUR - HOUR) && book.backups.len() == 1, "the 7 days start again");
        assert!(book.bury(HOUR) && book.backups.is_empty());
        assert!(book.bring_back().is_err() && book.removed, "nothing is left to bring back");
    }

    #[test]
    fn a_machine_that_does_not_know_its_last_backup_is_suspect() {
        let mut book = book(3);
        book.check_last("m1", &[3]);
        book.check_last("m1", &[2, 3]); // the answer about 3 was lost
        book.check_last("m2", &[]); // its first backup
        assert_eq!(book.notices(), []);
        book.backups.clear(); // deleted
        book.check_last("m1", &[2]);
        book.check_last("m2", &[]);
        assert!(book.notices()[0].text.contains("the key of m1 (backup 3)"));
    }

    #[test]
    fn a_changed_policy_takes_backups_out_of_the_trash_again() {
        let mut book = book(9);
        let on_disk = || (1..=9).map(id).collect();
        assert_eq!(book.clean(Policy::default(), HOUR, on_disk(), false), (vec![1, 2], vec![]));
        assert_eq!(book.clean(Policy::default(), HOUR, on_disk(), false), (vec![], vec![]));
        assert_eq!(
            book.backups[0].trashed,
            Some(Trashed { age_ms: HOUR.as_millis() as u64, by: TrashedBy::Retention })
        );
        let more = serde_json::from_str(r#"{"daily":9,"weekly":0,"monthly":0}"#).unwrap();
        assert_eq!(book.clean(more, HOUR, on_disk(), false), (vec![], vec![]));
        assert_eq!(book.backups[0].trashed, None);
    }
}
