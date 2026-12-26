//! Tells the server what is playing, one report after another.
//!
//! The server keeps whatever the last report said, so the order counts: a
//! progress report that overtakes a newer one brings back the track the
//! viewer has just switched away from. Reports arise on several threads
//! (mpv's worker, the window, the task that starts playback), so deciding on
//! one and putting it in the line happen under the same lock, and a single
//! task ([`Reports::run`]) sends them.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use tokio::sync::Notify;

use crate::api::JellyfinApi;
use crate::features::progress::{PlaybackReporter, ProgressReport, ReportTarget, ReportedTracks};

#[derive(Default)]
pub struct Reports {
    desk: Mutex<Desk>,
    arrived: Notify,
}

#[derive(Default)]
struct Desk {
    reporter: PlaybackReporter,
    /// The server the playing item came from, also after signing out.
    api: Option<JellyfinApi>,
    waiting: VecDeque<(JellyfinApi, Report)>,
}

#[derive(Clone, Debug, PartialEq)]
enum Report {
    Start(ProgressReport),
    Progress(ProgressReport),
    Stop {
        target: ReportTarget,
        position_seconds: f64,
    },
}

impl Reports {
    /// A new item is playing. The one before it, if any, has stopped.
    pub fn begin(
        &self,
        api: JellyfinApi,
        target: ReportTarget,
        position_seconds: f64,
        tracks: ReportedTracks,
    ) {
        self.finish();
        self.file(|desk| {
            desk.api = Some(api);
            Some(Report::Start(desk.reporter.begin(
                target,
                position_seconds,
                tracks,
            )))
        });
    }

    /// mpv moved the playhead.
    pub fn note_position(&self, seconds: f64) {
        self.note(|reporter, now| reporter.note_position(seconds, now));
    }

    /// mpv paused or resumed.
    pub fn note_paused(&self, paused: bool) {
        self.note(|reporter, now| reporter.note_paused(paused, now));
    }

    /// The viewer switched tracks.
    pub fn note_tracks(&self, change: impl FnOnce(&mut ReportedTracks)) {
        self.note(|reporter, now| reporter.note_tracks(change, now));
    }

    /// The subtitle `target` started with could not be had.
    pub fn note_missing_subtitle(&self, target: &ReportTarget, stream_index: i32) {
        self.note(|reporter, now| reporter.note_missing_subtitle(target, stream_index, now));
    }

    /// Playback ended or was left. Safe to call more than once: the stop is
    /// reported exactly once.
    pub fn finish(&self) {
        self.file(|desk| {
            let (target, position_seconds) = desk.reporter.finish()?;
            Some(Report::Stop {
                target,
                position_seconds,
            })
        });
    }

    /// Whether an item is playing and has not been reported stopped yet.
    pub fn is_active(&self) -> bool {
        self.desk().reporter.is_active()
    }

    /// Sends the reports as they come, for as long as the app runs. `stopped`
    /// is woken after each stop, once the server has it: it decides from that
    /// report whether the item counts as watched, so reading its state any
    /// earlier would show the old one.
    pub async fn run(&self, stopped: &Notify) {
        loop {
            let next = self.desk().waiting.pop_front();
            let Some((api, report)) = next else {
                self.arrived.notified().await;
                continue;
            };
            send(&api, &report).await;
            if matches!(report, Report::Stop { .. }) {
                stopped.notify_one();
            }
        }
    }

    fn note(&self, decide: impl FnOnce(&mut PlaybackReporter, Instant) -> Option<ProgressReport>) {
        self.file(|desk| decide(&mut desk.reporter, Instant::now()).map(Report::Progress));
    }

    fn file(&self, decide: impl FnOnce(&mut Desk) -> Option<Report>) {
        let mut desk = self.desk();
        let Some(report) = decide(&mut desk) else {
            return;
        };
        let Some(api) = desk.api.clone() else {
            return;
        };
        line_up(&mut desk.waiting, api, report);
        drop(desk);
        self.arrived.notify_one();
    }

    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Adds a report to the line. A progress report still waiting for its turn is
/// outdated by the next one of the same playback and is replaced, so behind a
/// server that does not answer the line does not grow while a video plays.
fn line_up<A>(waiting: &mut VecDeque<(A, Report)>, api: A, report: Report) {
    if let (Some((_, Report::Progress(last))), Report::Progress(new)) = (waiting.back(), &report)
        && last.target == new.target
    {
        waiting.pop_back();
    }
    waiting.push_back((api, report));
}

/// Reporting is best effort: a report that fails is logged and not sent again,
/// because the next one says everything it said.
async fn send(api: &JellyfinApi, report: &Report) {
    match report {
        Report::Start(report) => match api.report_playback_start(report).await {
            Ok(()) => tracing::info!(
                item = %report.target.item_id,
                position = report.position_seconds,
                tracks = ?report.tracks,
                "reported playback start"
            ),
            Err(error) => tracing::warn!(%error, "could not report playback start"),
        },
        Report::Progress(report) => match api.report_playback_progress(report).await {
            Ok(()) => tracing::debug!(
                item = %report.target.item_id,
                position = report.position_seconds,
                paused = report.paused,
                tracks = ?report.tracks,
                "reported playback progress"
            ),
            Err(error) => tracing::warn!(%error, "could not report playback progress"),
        },
        Report::Stop {
            target,
            position_seconds,
        } => match api.report_playback_stopped(target, *position_seconds).await {
            Ok(()) => tracing::info!(
                item = %target.item_id,
                position = position_seconds,
                "reported playback stop"
            ),
            Err(error) => tracing::warn!(%error, "could not report playback stop"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    use crate::services::session::StoredSession;

    fn target(item: &str) -> ReportTarget {
        ReportTarget {
            item_id: item.into(),
            media_source_id: item.into(),
            play_session_id: None,
        }
    }

    fn progress(item: &str, position_seconds: f64) -> Report {
        Report::Progress(ProgressReport {
            target: target(item),
            position_seconds,
            paused: false,
            tracks: ReportedTracks::default(),
        })
    }

    fn stop(item: &str) -> Report {
        Report::Stop {
            target: target(item),
            position_seconds: 9.0,
        }
    }

    #[test]
    fn only_outdated_progress_leaves_the_line() {
        let mut waiting = VecDeque::new();
        for report in [
            progress("a", 1.0),
            progress("a", 2.0),
            stop("a"),
            progress("b", 3.0),
            progress("c", 4.0),
            progress("c", 5.0),
            stop("c"),
        ] {
            line_up(&mut waiting, (), report);
        }
        let left = waiting.into_iter().map(|(_, report)| report);
        assert_eq!(
            left.collect::<Vec<_>>(),
            [
                progress("a", 2.0),
                stop("a"),
                progress("b", 3.0),
                progress("c", 5.0),
                stop("c"),
            ]
        );
    }

    /// A server that hands every request to the test and answers each as it
    /// says.
    async fn server(
        answers: Vec<(Duration, &'static str)>,
    ) -> (JellyfinApi, mpsc::UnboundedReceiver<(String, String)>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (seen, requests) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut answers = answers.into_iter();
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (delay, status) = answers.next().unwrap_or((Duration::ZERO, "204 No Content"));
                let mut request = Vec::new();
                let (head, body) = loop {
                    let mut part = [0; 4096];
                    let read = stream.read(&mut part).await.unwrap();
                    request.extend_from_slice(&part[..read]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    // Every body here is one JSON object without another in it.
                    if let Some((head, body)) = text.split_once("\r\n\r\n")
                        && body.ends_with('}')
                    {
                        break (head.to_owned(), body.to_owned());
                    }
                };
                let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                tokio::time::sleep(delay).await;
                seen.send((path, body)).unwrap();
                let answer =
                    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let api = JellyfinApi::from_session(StoredSession {
            server_url: format!("http://{address}/"),
            token: "test-token".into(),
            user_id: "user".into(),
        })
        .unwrap();
        (api, requests)
    }

    #[tokio::test]
    async fn a_slow_or_failing_report_is_not_overtaken_by_the_next() {
        let (api, mut requests) = server(vec![
            (Duration::from_millis(80), "500 Internal Server Error"),
            (Duration::from_millis(40), "204 No Content"),
        ])
        .await;
        let reports = Arc::new(Reports::default());
        let stopped = Arc::new(Notify::new());
        let (sender, landed) = (reports.clone(), stopped.clone());
        tokio::spawn(async move { sender.run(&landed).await });

        reports.begin(api, target("movie"), 0.0, ReportedTracks::default());
        assert!(reports.is_active());
        // Three quick presses of the subtitle key, and out at once.
        for subtitle in [3, 4, 5] {
            reports.note_tracks(|tracks| tracks.subtitle = Some(subtitle));
        }
        reports.finish();
        reports.finish();
        assert!(!reports.is_active());
        tokio::time::timeout(Duration::from_secs(5), stopped.notified())
            .await
            .expect("the stop wakes the refresh");

        let mut seen = Vec::new();
        while let Ok((path, body)) = requests.try_recv() {
            let body: serde_json::Value = serde_json::from_str(&body).unwrap();
            seen.push((path, body["SubtitleStreamIndex"].as_i64()));
        }
        assert_eq!(
            seen,
            [
                ("/Sessions/Playing".to_owned(), None),
                ("/Sessions/Playing/Progress".to_owned(), Some(5)),
                ("/Sessions/Playing/Stopped".to_owned(), None),
            ]
        );
    }

    #[tokio::test]
    async fn the_next_item_ends_the_one_before() {
        let (api, mut requests) = server(Vec::new()).await;
        let reports = Reports::default();
        reports.begin(api.clone(), target("one"), 0.0, ReportedTracks::default());
        reports.begin(api, target("two"), 0.0, ReportedTracks::default());
        let stopped = Notify::new();
        let mut paths = Vec::new();
        tokio::select! {
            () = reports.run(&stopped) => {}
            () = async {
                while paths.len() < 3 {
                    let (path, body) = requests.recv().await.unwrap();
                    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
                    paths.push((path, body["ItemId"].as_str().unwrap().to_owned()));
                }
            } => {}
        }
        let expected = [
            ("/Sessions/Playing", "one"),
            ("/Sessions/Playing/Stopped", "one"),
            ("/Sessions/Playing", "two"),
        ];
        assert_eq!(
            paths,
            expected.map(|(path, item)| (path.to_owned(), item.to_owned()))
        );
    }
}
