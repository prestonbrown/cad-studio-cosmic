//! One running copy of the app. A second launch asks the running copy for a
//! window over the session bus and ends; every design is a window of the one
//! process. Without a session bus each launch runs on its own.

use std::time::{Duration, Instant};

use cosmic::Application;
use cosmic::app::CosmicFlags;
use cosmic::dbus_activation::Details;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::fdo::RequestNameFlags;
use zbus::zvariant::Value;

use crate::app::CadStudio;

/// How long the running copy has to answer a launch.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

/// The action name of a launch handed over.
const LAUNCH: &str = "launch";

/// What a launch tells the running copy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    /// The version launched. The running copy may be older: an update
    /// replaces the installed files while it runs.
    pub version: Option<String>,
    /// The compositor's permission to bring a window forward. It is good for
    /// one window.
    pub token: Option<String>,
}

impl Launch {
    /// This process's own.
    fn own() -> Self {
        Launch {
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
            token: std::env::var("XDG_ACTIVATION_TOKEN")
                .ok()
                .filter(|token| !token.is_empty()),
        }
    }

    /// As `key=value` arguments: a copy of another version skips the keys it
    /// does not know.
    fn to_args(&self) -> Vec<String> {
        [("version", &self.version), ("token", &self.token)]
            .into_iter()
            .filter_map(|(key, value)| Some(format!("{key}={}", value.as_ref()?)))
            .collect()
    }

    fn from_args(args: &[String]) -> Self {
        let value = |key: &str| {
            args.iter()
                .filter_map(|arg| arg.split_once('='))
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
        };
        Launch {
            version: value("version"),
            token: value("token"),
        }
    }

    /// The launch a bus message stands for. The toolkit's plain activation
    /// carries nothing.
    pub fn received(details: &Details) -> Self {
        match details {
            Details::ActivateAction { action, args } if action == LAUNCH => Self::from_args(args),
            _ => Launch::default(),
        }
    }

    /// The version launched, where it is not `running`.
    pub fn other_version(&self, running: &str) -> Option<String> {
        self.version.clone().filter(|version| version != running)
    }
}

/// How the running copy took a launch.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// It opens the window; this process is done.
    Taken,
    /// There is none.
    NoCopy,
    /// It did not answer in time, as when its process is stopped. A copy with
    /// only its windows frozen still takes launches.
    Silent,
}

/// What a launch does.
pub enum Start {
    /// The running copy opens a window; this process is done.
    HandedOver,
    /// Run as the one copy, holding the claim to it until the process ends.
    Only(Connection),
    /// Run apart: there is no session bus, or the running copy is silent.
    Apart,
}

/// Hand this launch to the running copy, or become it.
pub fn start() -> Start {
    let bus = Builder::session()
        .map(|bus| bus.method_timeout(ANSWER_LIMIT))
        .and_then(Builder::build);
    match bus {
        Ok(bus) => start_on(bus, CadStudio::APP_ID, &Launch::own()),
        Err(_) => Start::Apart,
    }
}

/// The toolkit takes the app's name once its window is up, from any copy that
/// has it. So the copy that may start is settled before that, by a name of
/// its own that nobody can take over. A launch that finds it held asks until
/// the holder is up.
fn start_on(bus: Connection, name: &str, launch: &Launch) -> Start {
    let claim = format!("{name}.Only");
    let deadline = Instant::now() + ANSWER_LIMIT;
    loop {
        match ask(&bus, name, launch) {
            Answer::Taken => return Start::HandedOver,
            Answer::Silent => return Start::Apart,
            Answer::NoCopy => {}
        }
        match bus.request_name_with_flags(claim.as_str(), RequestNameFlags::DoNotQueue.into()) {
            Ok(_) => return Start::Only(bus),
            Err(zbus::Error::NameTaken) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return Start::Apart,
        }
    }
}

fn ask(bus: &Connection, name: &str, launch: &Launch) -> Answer {
    let path = format!("/{}", name.replace('.', "/"));
    let platform_data = std::collections::HashMap::<&str, Value<'_>>::new();
    let answer = bus.call_method(
        Some(name),
        path.as_str(),
        Some("org.freedesktop.DbusActivation"),
        "ActivateAction",
        &(LAUNCH, launch.to_args(), platform_data),
    );
    match answer {
        Ok(_) => Answer::Taken,
        Err(zbus::Error::InputOutput(why)) if why.kind() == std::io::ErrorKind::TimedOut => {
            Answer::Silent
        }
        Err(_) => Answer::NoCopy,
    }
}

/// The toolkit's own handover sends nothing: [`start`] has asked before.
#[derive(Debug, Clone)]
pub struct Flags;

impl CosmicFlags for Flags {
    type SubCommand = String;
    type Args = Vec<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(version: Option<&str>, token: Option<&str>) -> Launch {
        Launch {
            version: version.map(str::to_string),
            token: token.map(str::to_string),
        }
    }

    fn sent(launch: &Launch) -> Details {
        Details::ActivateAction {
            action: LAUNCH.to_string(),
            args: launch.to_args(),
        }
    }

    #[test]
    fn a_launch_arrives_as_it_was_sent() {
        for launch in [
            launch(Some("1.3.0"), Some("a=b=c")),
            launch(Some("1.3.0"), None),
            launch(None, None),
        ] {
            assert_eq!(Launch::received(&sent(&launch)), launch);
        }
    }

    #[test]
    fn what_another_version_adds_is_skipped() {
        let args = ["later=1", "bare", "version=2.0.0"].map(str::to_string);
        let details = Details::ActivateAction {
            action: LAUNCH.to_string(),
            args: args.to_vec(),
        };
        assert_eq!(Launch::received(&details), launch(Some("2.0.0"), None));
        assert_eq!(Launch::received(&Details::Activate), Launch::default());
    }

    #[test]
    fn only_another_version_is_named() {
        let version = |launched| launch(launched, None).other_version("1.3.0");
        assert_eq!(version(Some("1.3.1")).as_deref(), Some("1.3.1"));
        assert_eq!(version(Some("1.3.0")), None);
        assert_eq!(version(None), None);
    }

    /// A bus of the test's own, which ends with it.
    struct Bus {
        daemon: std::process::Child,
        address: String,
    }

    impl Bus {
        fn start() -> Self {
            use std::io::BufRead;
            let mut daemon = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("dbus-daemon, which this test needs, starts");
            let mut address = String::new();
            std::io::BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            Bus {
                daemon,
                address: address.trim().to_string(),
            }
        }

        fn connect(&self) -> zbus::blocking::connection::Builder<'_> {
            zbus::blocking::connection::Builder::address(self.address.as_str())
                .unwrap()
                .method_timeout(Duration::from_millis(500))
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    #[test]
    fn a_launch_is_taken_by_a_running_copy_and_only_by_one_that_answers() {
        const NAME: &str = "org.example.CadStudioTest";
        let bus = Bus::start();
        let asking = bus.connect().build().unwrap();
        let launch = launch(Some("1.3.0"), Some("token"));
        assert_eq!(ask(&asking, NAME, &launch), Answer::NoCopy);

        let mut served = cosmic::DbusActivation::new();
        let mut received = served.rx();
        let running = bus
            .connect()
            .serve_at("/org/example/CadStudioTest", served)
            .unwrap()
            .build()
            .unwrap();
        running.request_name(NAME).unwrap();
        assert_eq!(ask(&asking, NAME, &launch), Answer::Taken);
        let message = received.try_recv().expect("the running copy heard of it");
        assert_eq!(Launch::received(&message.msg), launch);
        drop(running);

        // it holds the name and reads nothing
        let hung = bus.connect().name(NAME).unwrap().build().unwrap();
        let _unread = zbus::blocking::MessageIterator::from(&hung);
        assert_eq!(ask(&asking, NAME, &launch), Answer::Silent);
    }

    #[test]
    fn of_launches_at_the_same_time_one_runs_and_the_others_reach_it() {
        const NAME: &str = "org.example.CadStudioTest";
        let bus = Bus::start();
        let launch = launch(Some("1.3.0"), None);
        let Start::Only(first) = start_on(bus.connect().build().unwrap(), NAME, &launch) else {
            panic!("the first launch runs");
        };
        std::thread::scope(|scope| {
            let others: Vec<_> = (0..3)
                .map(|_| {
                    let connection = bus.connect().build().unwrap();
                    scope.spawn(|| start_on(connection, NAME, &launch))
                })
                .collect();
            // the first one's window takes a while
            std::thread::sleep(Duration::from_millis(200));
            let _running = bus
                .connect()
                .serve_at("/org/example/CadStudioTest", cosmic::DbusActivation::new())
                .unwrap()
                .name(NAME)
                .unwrap()
                .build()
                .unwrap();
            for other in others {
                assert!(matches!(other.join().unwrap(), Start::HandedOver));
            }
        });
        drop(first);
        let next = start_on(bus.connect().build().unwrap(), NAME, &launch);
        assert!(matches!(next, Start::Only(_)), "it ended, so the next runs");
    }
}
