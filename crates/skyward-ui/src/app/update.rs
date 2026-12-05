//! The system update page: asking vivo's update server for the newest
//! system and downloading its full package.

use super::*;
use skyward_net::vivo_ota::Patch;

/// How far asking the update server for the newest system has come.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Check {
    #[default]
    Idle,
    Asking,
    Failed(Unanswered),
    /// The newest system the server knows; none when it knows of none for
    /// the installed one.
    Answered(Option<Patch>),
}

/// What internal storage holds of the newest system's full package.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Have {
    #[default]
    Nothing,
    /// Part of it, this many bytes, from a download stopped before its end.
    Part(u64),
    /// All of it, checked, this many bytes.
    Whole(u64),
}

/// Downloading the newest system's full package, as the update page shows
/// it: how far it has come, how fast, and how it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadJob {
    /// None until the download has begun.
    pub progress: Option<Progress>,
    /// Bytes a second.
    pub rate: u64,
    pub outcome: Option<DownloadEnd>,
    /// Stopping was asked for and is under way.
    pub stopping: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadEnd {
    Downloaded,
    Stopped,
    Failed(Failure),
}

/// Where the full packages downloaded go, from the top of internal
/// storage: the folder the stock updater keeps them in.
pub const DOWNLOADS: &str = "downloaded_rom";

impl App {
    /// What the update server answered, and what internal storage holds of
    /// the full package of the newest system it told of.
    pub fn update_checked(&mut self, answer: Result<Option<Patch>, Unanswered>, have: Have) {
        self.state.update_detail = None;
        self.state.check = match answer {
            Ok(newest) => Check::Answered(newest),
            Err(why) => Check::Failed(why),
        };
        self.state.have = have;
        if matches!(self.screen(), Screen::Advanced | Screen::Update) {
            self.refresh();
        }
    }

    /// What the server's page says the newest system changes.
    pub fn system_detail(&mut self, detail: Result<skyward_net::vivo_ota::UpdateDetail, String>) {
        self.state.update_detail = Some(detail);
        if self.screen() == Screen::Update {
            self.refresh();
        }
    }

    /// The serial number the phone leaves in reach, for the About page.
    pub fn set_identity(&mut self, serial: Option<String>) {
        self.state.serial = serial;
    }

    /// How far downloading the full package has come, and how fast it goes,
    /// in bytes a second.
    pub fn download_progress(&mut self, progress: Progress, rate: u64) {
        let job = self.state.download.as_mut().expect("only a download under way moves on");
        job.progress = Some(progress);
        job.rate = rate;
        if self.screen() == Screen::Update {
            self.refresh();
        }
    }

    /// Downloading the full package has ended, leaving `have` of it: the
    /// update page says how, lit for the user to read.
    pub fn download_ended(&mut self, end: DownloadEnd, have: Have, now: u64) {
        let job = self.state.download.as_mut().expect("only a download under way ends");
        job.stopping = false;
        job.outcome = Some(end);
        self.state.have = have;
        self.wake(now);
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::*;

    fn newest() -> Patch {
        Patch {
            version: "16.5.18.0.W10.V000L1".into(),
            package_url: String::new(),
            name: "2026111806512485b82009bcb8c6053fd2c4cfc78e97db.zip".into(),
            sha256: "7eeb1c7f7caa7eccdf5be7158f72c1f49e1495e7992b649ba3ebe6715d06e680".into(),
            size: 9_894_055_121,
            detail_url: String::new(),
            ota_type: "patch".into(),
        }
    }

    #[test]
    fn the_official_notes_open_on_a_page_of_their_own() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Update, W, H, PPD);
        app.update_checked(Ok(Some(newest())), Have::Nothing);
        app.system_detail(Ok(skyward_net::vivo_ota::UpdateDetail {
            head: "A steadier system".into(),
            sections: vec![("System".into(), vec!["Fixed a fault".into()])],
            notice_title: "Notes".into(),
            notices: vec!["Back up first".into()],
        }));
        assert_eq!(tap(&mut app, &f, &i, Action::Open(Screen::UpdateNotes)), Vec::new());
        assert_eq!(app.screen(), Screen::UpdateNotes);
    }

    #[test]
    fn the_home_page_ends_with_the_system_update() {
        let f = fonts();
        let mut app = App::new(Screen::Home, W, H, PPD);
        let frame = app.frame(&f, &info());
        assert_eq!(frame.hits.last().map(|h| h.action), Some(Action::Open(Screen::Update)));
    }

    #[test]
    fn the_update_page_asks_for_the_newest_system_and_downloads_its_package() {
        let (f, i) = (fonts(), DeviceInfo { os_version: Some("16.5.17.1.W10".into()), ..info() });
        let mut app = App::new(Screen::Update, W, H, PPD);
        app.state.data = Data::Open;
        app.set_wlan(connected("Skyward"));
        assert_eq!(tap(&mut app, &f, &i, Action::CheckUpdate), vec![Effect::CheckUpdate]);
        assert_eq!(app.state.check, Check::Asking);
        app.update_checked(Ok(Some(newest())), Have::Nothing);
        assert_eq!(tap(&mut app, &f, &i, Action::Download), vec![Effect::Download(newest())]);
        app.download_progress(Progress::Downloading { done: 1_000_000_000, total: 9_894_055_121 }, 12_000_000);
        assert!(app.state.downloading());
        app.download_ended(DownloadEnd::Downloaded, Have::Whole(9_894_055_121), 0);
        assert_eq!(
            tap_at(&mut app, &f, &i, Action::InstallDownloaded, 8000),
            vec![Effect::InstallFile(Place::Storage, format!("{DOWNLOADS}/{}", newest().name))]
        );
        assert_eq!(app.screen(), Screen::Installing);
    }
}
