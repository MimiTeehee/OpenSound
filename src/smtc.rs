//! Windows System Media Transport Controls (SMTC) integration via WinRT
//! (`ISystemMediaTransportControlsInterop::GetForWindow`).
//!
//! Feeds live Title / Artist / Album / Cover Art & PlaybackStatus to Windows' native
//! media flyout, lock screen, hardware media keys, and YASB Media widget, while wiring
//! Play/Pause/Next/Previous/Stop button presses directly into OpenSound's audio engine
//! (even while minimized or hidden in the system tray!).

#[cfg(not(windows))]
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtcCommand {
    Play,
    Pause,
    Next,
    Previous,
    Stop,
}

#[cfg(windows)]
mod win_smtc {
    use super::SmtcCommand;
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use windows::Foundation::TypedEventHandler;
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    };
    use windows::Storage::Streams::{
        DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
    use windows_core::HSTRING;

    pub struct SmtcController {
        controls: Option<SystemMediaTransportControls>,
        initialized: bool,
        last_key: Option<(Option<PathBuf>, String, String, String)>,
        last_playing: Option<(bool, bool)>,
        pending: Arc<Mutex<Vec<SmtcCommand>>>,
    }

    impl SmtcController {
        pub fn new() -> Self {
            Self {
                controls: None,
                initialized: false,
                last_key: None,
                last_playing: None,
                pending: Arc::new(Mutex::new(Vec::new())),
            }
        }

        /// Lazily initializes SMTC on `hwnd_raw`. Safe to call multiple times; never panics.
        pub fn init(
            &mut self,
            hwnd_raw: isize,
            direct_cb: impl Fn(SmtcCommand) + Send + Sync + 'static,
        ) {
            if self.initialized || hwnd_raw == 0 {
                return;
            }
            self.initialized = true;

            let init_res = (|| -> windows_core::Result<SystemMediaTransportControls> {
                let interop: ISystemMediaTransportControlsInterop = windows_core::factory::<
                    SystemMediaTransportControls,
                    ISystemMediaTransportControlsInterop,
                >()?;
                let smtc: SystemMediaTransportControls =
                    unsafe { interop.GetForWindow(HWND(hwnd_raw as *mut c_void))? };
                smtc.SetIsEnabled(true)?;
                smtc.SetIsPlayEnabled(true)?;
                smtc.SetIsPauseEnabled(true)?;
                smtc.SetIsNextEnabled(true)?;
                smtc.SetIsPreviousEnabled(true)?;
                smtc.SetIsStopEnabled(true)?;

                let pending = Arc::clone(&self.pending);
                let cb = Arc::new(direct_cb);
                let handler = TypedEventHandler::<
                    SystemMediaTransportControls,
                    SystemMediaTransportControlsButtonPressedEventArgs,
                >::new(move |_sender, args| {
                    if let Some(args) = args {
                        if let Ok(btn) = args.Button() {
                            let cmd = match btn {
                                SystemMediaTransportControlsButton::Play => Some(SmtcCommand::Play),
                                SystemMediaTransportControlsButton::Pause => {
                                    Some(SmtcCommand::Pause)
                                }
                                SystemMediaTransportControlsButton::Next => Some(SmtcCommand::Next),
                                SystemMediaTransportControlsButton::Previous => {
                                    Some(SmtcCommand::Previous)
                                }
                                SystemMediaTransportControlsButton::Stop => Some(SmtcCommand::Stop),
                                _ => None,
                            };
                            if let Some(c) = cmd {
                                cb(c);
                                if let Ok(mut q) = pending.lock() {
                                    q.push(c);
                                }
                            }
                        }
                    }
                    Ok(())
                });
                let _ = smtc.ButtonPressed(&handler)?;
                Ok(smtc)
            })();

            if let Ok(smtc) = init_res {
                self.controls = Some(smtc);
            }
        }

        pub fn drain_commands(&self) -> Vec<SmtcCommand> {
            self.pending
                .lock()
                .map(|mut q| std::mem::take(&mut *q))
                .unwrap_or_default()
        }

        pub fn update_playback_status(&mut self, playing: bool, has_track: bool) {
            let key = (playing, has_track);
            if self.last_playing == Some(key) {
                return;
            }
            self.last_playing = Some(key);
            let Some(ref smtc) = self.controls else {
                return;
            };
            let status = if !has_track {
                MediaPlaybackStatus::Stopped
            } else if playing {
                MediaPlaybackStatus::Playing
            } else {
                MediaPlaybackStatus::Paused
            };
            let _ = smtc.SetPlaybackStatus(status);
        }

        pub fn update_metadata(
            &mut self,
            path: Option<&Path>,
            title: &str,
            artist: &str,
            album: &str,
            cover_bytes: Option<&[u8]>,
        ) {
            let key = (
                path.map(Path::to_path_buf),
                title.to_string(),
                artist.to_string(),
                album.to_string(),
            );
            if self.last_key.as_ref() == Some(&key) {
                return;
            }
            self.last_key = Some(key);

            let Some(ref smtc) = self.controls else {
                return;
            };
            let Ok(updater) = smtc.DisplayUpdater() else {
                return;
            };
            let _ = updater.ClearAll();
            let _ = updater.SetType(MediaPlaybackType::Music);
            if let Ok(music) = updater.MusicProperties() {
                let _ = music.SetTitle(&HSTRING::from(title));
                let _ = music.SetArtist(&HSTRING::from(artist));
                let _ = music.SetAlbumTitle(&HSTRING::from(album));
            }
            if let Some(bytes) = cover_bytes {
                if let Ok(stream) = InMemoryRandomAccessStream::new() {
                    if let Ok(writer) = DataWriter::CreateDataWriter(&stream) {
                        if writer.WriteBytes(bytes).is_ok() {
                            if let Ok(store_op) = writer.StoreAsync() {
                                let _ = store_op.get();
                            }
                            let _ = writer.DetachStream();
                            let _ = stream.Seek(0);
                            if let Ok(ras_ref) = RandomAccessStreamReference::CreateFromStream(&stream)
                            {
                                let _ = updater.SetThumbnail(&ras_ref);
                            }
                        }
                    }
                }
            }
            let _ = updater.Update();
        }
    }
}

#[cfg(windows)]
pub use win_smtc::SmtcController;

#[cfg(not(windows))]
pub struct SmtcController;

#[cfg(not(windows))]
impl SmtcController {
    pub fn new() -> Self {
        Self
    }
    pub fn init(
        &mut self,
        _hwnd_raw: isize,
        _direct_cb: impl Fn(SmtcCommand) + Send + Sync + 'static,
    ) {
    }
    pub fn drain_commands(&self) -> Vec<SmtcCommand> {
        Vec::new()
    }
    pub fn update_playback_status(&mut self, _playing: bool, _has_track: bool) {}
    pub fn update_metadata(
        &mut self,
        _path: Option<&Path>,
        _title: &str,
        _artist: &str,
        _album: &str,
        _cover_bytes: Option<&[u8]>,
    ) {
    }
}
