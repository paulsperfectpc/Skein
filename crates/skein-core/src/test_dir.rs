//! A folder for one test, gone when the test ends, also when it fails. Only for tests.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Clones are the same folder, for a test that starts a second Hub on it. The last one removes it.
#[derive(Clone)]
pub struct TestDir(Arc<Root>);

struct Root {
    root: PathBuf,
    dir: PathBuf,
}

impl TestDir {
    /// The folder itself is not there yet: some tests want to see it being made. It lies in one of
    /// its own, because a Hub keeps its keys beside its data and not inside.
    pub fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("skein_{name}_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("a folder for the test");
        Self(Arc::new(Root { dir: root.join("dir"), root }))
    }

    /// The same, already made.
    pub fn made(name: &str) -> Self {
        let dir = Self::new(name);
        std::fs::create_dir(&*dir).expect("a folder for the test");
        dir
    }
}

impl Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0.dir
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        self
    }
}

impl AsRef<std::ffi::OsStr> for TestDir {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.as_os_str()
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        // A Hub that is still stopping may write once more in between.
        for _ in 0..5 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Turns on every agent that the computers of a project have, as their owners would in the Hub. For tests of what
/// happens once an agent is started: call it after the computers checked in. They also let everybody use them.
pub fn turn_on_agents(db: &crate::db::SkeinDb, project: &str) {
    for person in db.names_in_owner_keys().expect("the people") {
        db.set_lend_mode(project, &person, "allow").expect("the choice");
    }
    for worker in db.list_wake_runners(Some(project)).expect("the workers") {
        let all = worker.found.iter().map(|agent| (agent.clone(), true)).collect();
        db.switch_agents(&worker.runner_id, project, &all).expect("the switches");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_one_removes_everything_also_beside_the_folder() {
        let dir = TestDir::made("test_dir");
        let root = dir.parent().unwrap().to_path_buf();
        std::fs::write(dir.join("a"), "a").unwrap();
        std::fs::create_dir(root.join(".dir-keys")).unwrap();
        let again = dir.clone();
        drop(dir);
        assert!(again.join("a").exists());
        drop(again);
        assert!(!root.exists());
    }

    #[test]
    fn a_failed_test_leaves_nothing_either() {
        let (tx, rx) = std::sync::mpsc::channel();
        let failed = std::thread::spawn(move || {
            let dir = TestDir::made("test_dir_failed");
            tx.send(dir.parent().unwrap().to_path_buf()).unwrap();
            panic!("on purpose");
        });
        assert!(failed.join().is_err());
        assert!(!rx.recv().unwrap().exists());
    }
}
