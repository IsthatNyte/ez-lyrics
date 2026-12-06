use crate::lyrics::load_track_data;
use crate::state::SharedState;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

#[derive(Debug)]
pub enum MediaCommand {
    TogglePlay,
    Next,
    Prev,
    Seek(f64),
}

fn find_spotify_session(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> Option<GlobalSystemMediaTransportControlsSession> {
    if let Ok(sessions) = mgr.GetSessions() {
        let count = sessions.Size().unwrap_or(0);
        let mut fallback: Option<GlobalSystemMediaTransportControlsSession> = None;
        for i in 0..count {
            if let Ok(sess) = sessions.GetAt(i) {
                let app_id = sess
                    .SourceAppUserModelId()
                    .map(|s| s.to_string().to_lowercase())
                    .unwrap_or_default();
                if app_id.contains("spotify") {
                    return Some(sess);
                }
                if fallback.is_none() {
                    fallback = Some(sess);
                }
            }
        }
        if fallback.is_some() {
            return fallback;
        }
    }
    mgr.GetCurrentSession().ok()
}

pub fn spawn_media_task(
    rt: &tokio::runtime::Handle,
    state: SharedState,
    mut cmd_rx: mpsc::UnboundedReceiver<MediaCommand>,
) {
    let rt_handle = rt.clone();
    std::thread::spawn(move || {
        let mgr = match GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .and_then(|op| op.get())
        {
            Ok(m) => m,
            Err(_) => return,
        };

        let mut last_track_key = String::new();
        let mut last_raw_pos = -1.0f64;
        let mut last_pos_update = Instant::now();

        loop {
            let session_opt = find_spotify_session(&mgr);

            // Process any pending media control commands immediately
            while let Ok(cmd) = cmd_rx.try_recv() {
                if let Some(ref sess) = session_opt {
                    match cmd {
                        MediaCommand::TogglePlay => {
                            let _ = sess.TryTogglePlayPauseAsync();
                        }
                        MediaCommand::Next => {
                            let _ = sess.TrySkipNextAsync();
                        }
                        MediaCommand::Prev => {
                            let _ = sess.TrySkipPreviousAsync();
                        }
                        MediaCommand::Seek(sec) => {
                            let ticks = (sec.max(0.0) * 10_000_000.0) as i64;
                            let _ = sess.TryChangePlaybackPositionAsync(ticks);
                            last_raw_pos = sec;
                            last_pos_update = Instant::now();
                            let mut st = state.lock().unwrap();
                            st.base_pos = sec;
                        }
                    }
                }
            }

            if let Some(ref sess) = session_opt {
                let playing = sess
                    .GetPlaybackInfo()
                    .and_then(|pi| pi.PlaybackStatus())
                    .map(|s| s == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing)
                    .unwrap_or(false);

                let (raw_pos, dur_sec) = sess
                    .GetTimelineProperties()
                    .map(|tl| {
                        let p = tl.Position().map(|d| d.Duration as f64 / 10_000_000.0).unwrap_or(0.0);
                        let end = tl.EndTime().map(|d| d.Duration as f64 / 10_000_000.0).unwrap_or(180.0);
                        (p.max(0.0), if end > 1.0 { end } else { 180.0 })
                    })
                    .unwrap_or((0.0, 180.0));

                // Smoothly extrapolate SMTC position between timeline ticks
                let interp_pos = if (raw_pos - last_raw_pos).abs() > 0.05 {
                    last_raw_pos = raw_pos;
                    last_pos_update = Instant::now();
                    raw_pos
                } else if playing {
                    (last_raw_pos + last_pos_update.elapsed().as_secs_f64()).min(dur_sec)
                } else {
                    last_raw_pos.max(0.0)
                };

                if let Ok(op) = sess.TryGetMediaPropertiesAsync() {
                    if let Ok(props) = op.get() {
                        let title = props.Title().map(|s| s.to_string()).unwrap_or_default();
                        let artist = props.Artist().map(|s| s.to_string()).unwrap_or_default();
                        let album = props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default();

                        if !title.trim().is_empty() {
                            let track_key = format!("{}::{}", artist.trim(), title.trim());
                            {
                                let mut st = state.lock().unwrap();
                                st.is_playing = playing;
                                st.base_pos = interp_pos;
                                st.duration = dur_sec;
                            }

                            if track_key != last_track_key {
                                last_track_key = track_key;
                                last_raw_pos = raw_pos;
                                last_pos_update = Instant::now();

                                {
                                    let mut st = state.lock().unwrap();
                                    st.current_track = title.clone();
                                    st.current_artist = artist.clone();
                                    st.current_album = album.clone();
                                    st.duration = dur_sec;
                                    st.base_pos = raw_pos;
                                    st.version += 1;
                                }

                                let st_clone = state.clone();
                                rt_handle.spawn(async move {
                                    load_track_data(st_clone, artist, title, dur_sec, album).await;
                                });
                            }
                        }
                    }
                }
            } else {
                let mut st = state.lock().unwrap();
                st.is_playing = false;
            }

            std::thread::sleep(Duration::from_millis(120));
        }
    });
}
