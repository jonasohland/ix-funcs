//! Creates, replaces and removes flows in a temporary domain.

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Barrier,
        atomic::{AtomicU32, Ordering},
    },
    thread::sleep,
    time::{Duration, Instant, SystemTime},
};

use ix_packet_flow::{Config, Error, Reader, Writer, remove_unused};

const ID: &str = "5fbec3b1-1b0f-417d-9059-8b94a47197ed";
const CONFIG: Config = Config { slot_count: 8, slot_size: 256 };
const CHILD_DOMAIN: &str = "IX_PACKET_FLOW_TEST_DOMAIN";

struct Domain(PathBuf);

impl Domain {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/dev/shm/ix-packet-flow-{}-{count}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn create(&self, definition: &str) -> Result<Writer, Error> {
        Writer::create(&self.0, ID, definition, CONFIG)
    }

    fn open(&self) -> Result<Reader, Error> {
        Reader::open(&self.0, ID)
    }

    fn flow(&self) -> PathBuf {
        self.0.join(format!("{ID}.ix-packet-flow"))
    }

    fn entries(&self) -> usize {
        fs::read_dir(&self.0).unwrap().count()
    }

    /// Starts a process with a writer and kills it. Returns a reader of the flow.
    fn crash_writer(&self) -> Reader {
        let mut child = KillOnDrop(
            Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "child_writer"])
                .env(CHILD_DOMAIN, &self.0)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let reader = loop {
            match self.open() {
                Ok(reader) => break reader,
                Err(error) => assert!(Instant::now() < deadline, "{error}"),
            }
            sleep(Duration::from_millis(1));
        };
        assert!(matches!(self.create("new"), Err(Error::InUse(_))));
        assert_eq!(remove_unused(&self.0).unwrap(), 0);
        child.kill();
        reader
    }
}

impl Drop for Domain {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct KillOnDrop(Child);

impl KillOnDrop {
    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        self.kill();
    }
}

#[test]
#[ignore = "is started by other tests as a separate process"]
fn child_writer() {
    let Some(domain) = std::env::var_os(CHILD_DOMAIN) else { return };
    let _writer = Writer::create(Path::new(&domain), ID, "child", CONFIG).unwrap();
    sleep(Duration::from_secs(60));
}

fn age(path: &Path) {
    File::open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(120)).unwrap();
}

#[test]
fn creates_and_removes_a_flow() {
    let domain = Domain::new();
    assert!(matches!(domain.open(), Err(Error::NotFound(_))));
    let writer = domain.create("definition").unwrap();
    assert_eq!(domain.entries(), 1);

    let reader = domain.open().unwrap();
    assert_eq!((reader.config(), reader.definition()), (CONFIG, "definition"));
    assert!(!reader.is_closed());

    drop(writer);
    assert!(reader.is_closed());
    assert_eq!(domain.entries(), 0);
    assert!(matches!(domain.open(), Err(Error::NotFound(_))));
}

#[test]
fn has_only_one_writer() {
    let domain = Domain::new();
    let writer = domain.create("first").unwrap();
    assert!(matches!(domain.create("second"), Err(Error::InUse(_))));
    assert_eq!(domain.entries(), 1);
    assert_eq!(domain.open().unwrap().definition(), "first");

    drop(writer);
    let _writer = domain.create("second").unwrap();
    assert_eq!(domain.open().unwrap().definition(), "second");
}

#[test]
fn replaces_the_flow_of_a_crashed_writer() {
    let domain = Domain::new();
    let old = domain.crash_writer();
    assert!(!old.is_closed());

    let _writer = domain.create("new").unwrap();
    assert!(old.is_closed());
    assert_eq!(old.definition(), "child");
    assert_eq!(domain.open().unwrap().definition(), "new");
    assert_eq!(domain.entries(), 1);
}

#[test]
fn removes_unused_flows() {
    let domain = Domain::new();
    let old = domain.crash_writer();
    let used = "00000000-0000-0000-0000-000000000001";
    let _writer = Writer::create(&domain.0, used, "", CONFIG).unwrap();
    let mxl = domain.0.join(format!("{ID}.mxl-flow"));
    fs::create_dir(&mxl).unwrap();
    fs::write(mxl.join("data"), "").unwrap();

    assert_eq!(remove_unused(&domain.0).unwrap(), 1);
    assert!(old.is_closed());
    assert!(matches!(domain.open(), Err(Error::NotFound(_))));
    assert!(Reader::open(&domain.0, used).is_ok());
    assert!(mxl.exists());
}

#[test]
fn removes_old_temporary_directories() {
    let domain = Domain::new();
    let create = |name: &str| {
        let path = domain.0.join(format!(".ix-packet-tmp-{name}"));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("data"), "").unwrap();
        path
    };
    let (new, old, locked) = (create("new"), create("old"), create("locked"));
    let lock = File::open(locked.join("data")).unwrap();
    lock.lock().unwrap();
    age(&old);
    age(&locked);

    assert_eq!(remove_unused(&domain.0).unwrap(), 0);
    assert!(new.exists() && !old.exists() && locked.exists());
}

#[test]
fn replaces_a_flow_with_an_unknown_layout() {
    let domain = Domain::new();
    fs::create_dir(domain.flow()).unwrap();
    fs::write(domain.flow().join("data"), [0; 8192]).unwrap();
    fs::write(domain.flow().join("flow_def.json"), "").unwrap();
    assert!(matches!(domain.open(), Err(Error::UnknownLayout(_))));
    let _writer = domain.create("new").unwrap();
    assert_eq!(domain.open().unwrap().definition(), "new");
}

#[test]
fn does_not_remove_the_flow_of_another_writer() {
    let domain = Domain::new();
    let first = domain.create("first").unwrap();
    let reader = domain.open().unwrap();
    fs::remove_dir_all(domain.flow()).unwrap();
    assert!(reader.is_closed());

    let _second = domain.create("second").unwrap();
    drop(first);
    assert_eq!(domain.open().unwrap().definition(), "second");
}

#[test]
fn leaves_nothing_after_an_error() {
    let domain = Domain::new();
    let create = |config| Writer::create(&domain.0, ID, "", config);
    assert!(matches!(create(Config { slot_count: 1, slot_size: 64 }), Err(Error::InvalidConfig(_))));
    // Is larger than the tmpfs.
    assert!(matches!(create(Config { slot_count: 1 << 20, slot_size: 1 << 30 }), Err(Error::Io(..))));
    assert_eq!(domain.entries(), 0);
}

#[test]
fn one_of_several_writers_replaces_an_unused_flow() {
    const THREADS: usize = 8;
    let domain = Domain::new();
    for _ in 0..100 {
        // The lock is released when the process ends, so a flow with an unlocked file is the same as after a crash.
        fs::create_dir(domain.flow()).unwrap();
        fs::write(domain.flow().join("data"), "").unwrap();
        let barrier = Barrier::new(THREADS);
        let results: Vec<_> = std::thread::scope(|scope| {
            let create = || {
                barrier.wait();
                domain.create("new")
            };
            let threads: Vec<_> = (0..THREADS).map(|_| scope.spawn(create)).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        let (created, failed): (Vec<_>, Vec<_>) = results.into_iter().partition(Result::is_ok);
        assert_eq!(created.len(), 1);
        assert!(failed.iter().all(|result| matches!(result, Err(Error::InUse(_)))));
        assert!(!domain.open().unwrap().is_closed());
        drop(created);
        assert_eq!(domain.entries(), 0);
    }
}
