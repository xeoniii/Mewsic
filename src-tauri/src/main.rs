// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/*
 * Copyright (C) 2026 xeoniii <https://github.com/xeoniii>
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */

use base64::{engine::general_purpose, Engine as _};
use discord_rich_presence::{activity, DiscordIpc, DiscordIpcClient};
use log;
use image::io::Reader as ImageReader;
use lofty::{
    Accessor, AudioFile, ItemKey, MimeType, Picture, PictureType, Tag, TagType, TaggedFileExt,
};
use percent_encoding::percent_decode_str;
use rayon::prelude::*;
use rustc_hash::FxHasher;
use serde::{Deserialize, Serialize};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager};
use tiny_http::{Header, Response, Server};
use url::Url;
use sysinfo::{System};
use mimalloc::MiMalloc;
use walkdir::WalkDir;

mod media_controls;
use media_controls::{MediaManagerState, update_media_metadata, update_media_playback, clear_media_controls};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub year: Option<u32>,
    pub duration: f64,
    pub track_number: Option<u32>,
    pub file_path: String,
    pub file_name: String,
    pub file_size: u64,
    pub format: String,
    pub lyrics: Option<String>,
    pub date_added: u64,
    pub source_id: Option<String>,
    pub provider: Option<String>,
    pub cover_art: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub file_path: String,
    pub track_ids: Vec<String>,
    pub created_at: u64,
    pub tracks: Option<Vec<Track>>,
    pub cover_art: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AppStats {
    pub cpu: f32,
    pub memory: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ScanResult {
    pub tracks: Vec<Track>,
    pub total: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AppPaths {
    pub music_dir: String,
    pub playlists_dir: String,
    pub covers_dir: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PluginData {
    pub id: String,
    pub manifest: serde_json::Value,
    pub js_content: Option<String>,
    pub css_content: Option<String>,
}

enum DiscordCommand {
    Update {
        title: String,
        artist: String,
        is_playing: bool,
        current_time: f64,
        duration: f64,
        playlist_name: String,
        cover_url: Option<String>,
    },
    Clear,
}

pub struct DiscordState {
    tx: Mutex<std::sync::mpsc::Sender<DiscordCommand>>,
    connected: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl DiscordState {
    fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<DiscordCommand>();
        let connected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let connected_clone = connected.clone();

        std::thread::spawn(move || {
            let mut client: Option<DiscordIpcClient> = None;
            let mut last_attempt = 0;

            for cmd in rx {
                match cmd {
                    DiscordCommand::Update {
                        title,
                        artist,
                        is_playing,
                        current_time,
                        duration,
                        playlist_name,
                        cover_url,
                    } => {
                        let now = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();

                        if client.is_none() && now - last_attempt > 10 {
                            last_attempt = now;
                            if let Ok(mut c) = DiscordIpcClient::new("1497554583726329938") {
                                if c.connect().is_ok() {
                                    client = Some(c);
                                    connected_clone.store(true, std::sync::atomic::Ordering::Relaxed);
                                }
                            }
                        }

                        if let Some(c) = client.as_mut() {
                            let mut activity = activity::Activity::new();
                            let large_image = cover_url.unwrap_or_else(|| "cover".to_string());

                            let large_text = if is_playing { 
                                playlist_name.clone() 
                            } else { 
                                "PAUSED".to_string() 
                            };
                            let details = title.clone();
                            let state_str = format!("by {}", artist);
                            let (small_image, small_text) = if is_playing {
                                ("icon".to_string(), "Playing".to_string())
                            } else {
                                let mins = (current_time / 60.0).floor() as u32;
                                let secs = (current_time % 60.0).floor() as u32;
                                ("pause".to_string(), format!("Paused at {:02}:{:02}", mins, secs))
                            };

                            if title == "Idle" {
                                activity = activity
                                    .details("Idle")
                                    .state("Nothing playing")
                                    .assets(
                                        activity::Assets::new()
                                            .large_image(&large_image)
                                            .large_text("Mewsic")
                                    )
                                    .buttons(vec![activity::Button::new(
                                        "Download Mewsic",
                                        "https://xeoniii.github.io/Mewsic",
                                    )]);
                            } else {
                                activity = activity
                                    .details(&details)
                                    .state(&state_str)
                                    .activity_type(activity::ActivityType::Listening)
                                    .assets(
                                        activity::Assets::new()
                                            .large_image(&large_image)
                                            .small_image(&small_image)
                                            .large_text(&large_text)
                                            .small_text(&small_text),
                                    )
                                    .buttons(vec![activity::Button::new(
                                        "Download Mewsic",
                                        "https://xeoniii.github.io/Mewsic",
                                    )]);

                                let (start_time, bar_duration) = if is_playing {
                                    (now as i64 - current_time as i64, if duration > 0.0 { duration as i64 } else { 0 })
                                } else {
                                    (now as i64, 3600)
                                };

                                let mut timestamps = activity::Timestamps::new().start(start_time);
                                if bar_duration > 0 {
                                    timestamps = timestamps.end(start_time + bar_duration);
                                }
                                activity = activity.timestamps(timestamps);
                            }

                            if c.set_activity(activity).is_err() {
                                client = None;
                                connected_clone.store(false, std::sync::atomic::Ordering::Relaxed);
                            } else {
                                connected_clone.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        } else {
                            connected_clone.store(false, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                    DiscordCommand::Clear => {
                        if let Some(mut c) = client.take() {
                            let _ = c.clear_activity();
                            let _ = c.close();
                        }
                        connected_clone.store(false, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }
        });

        Self {
            tx: Mutex::new(tx),
            connected,
        }
    }
}

#[derive(Clone)]
pub struct ActiveDownloadHandle {
    pub cancelled: Arc<AtomicBool>,
    pub pid: Arc<Mutex<Option<u32>>>,
    pub target_path: Arc<Mutex<Option<PathBuf>>>,
}

struct ActiveDownloadGuard {
    app_handle: tauri::AppHandle,
    download_id: String,
}

impl Drop for ActiveDownloadGuard {
    fn drop(&mut self) {
        if let Some(state) = self.app_handle.try_state::<AppState>() {
            if let Ok(mut map) = state.active_downloads.lock() {
                map.remove(&self.download_id);
            }
        }
    }
}

pub struct AppState {
    pub tray_enabled: AtomicBool,
    pub dev_mode_enabled: AtomicBool,
    pub active_downloads: Mutex<std::collections::HashMap<String, ActiveDownloadHandle>>,
    pub is_updating_dependencies: AtomicBool,
    pub dependency_update_status: Mutex<String>,
    pub http_client: Mutex<Option<reqwest::Client>>,
    pub download_semaphore: Arc<tokio::sync::Semaphore>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct HarbourSearchResult {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub cover_art: String,
    pub url: String,
    pub preview_url: Option<String>,
    pub year: Option<i32>,
    pub genre: Option<String>,
}

pub struct HarbourState {
    pub token: Mutex<Option<String>>,
    pub token_expiry: Mutex<u64>,
}

static COVERS_CACHE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static COVER_MEM_CACHE: Mutex<Option<std::collections::HashMap<String, Vec<u8>>>> = Mutex::new(None);
#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;


fn is_audio_file(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => matches!(
            ext.to_lowercase().as_str(),
            "mp3" | "flac" | "ogg" | "wav" | "aac" | "m4a" | "opus" | "wma" | "aiff"
        ),
        None => false,
    }
}

fn hash_string(s: &str) -> u64 {
    let mut h = FxHasher::default();
    s.hash(&mut h);
    h.finish()
}

fn clean_lrc_tags(raw: &str) -> String {
    if raw.contains('<') && raw.contains('>') {
        static TAG_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = TAG_RE.get_or_init(|| regex::Regex::new(r#"<[^>]+>"#).unwrap());
        return re.replace_all(raw, "")
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join("\n");
    }
    raw.to_string()
}

fn parse_track(path: &Path) -> Result<Track, String> {
    let file_path = path.to_string_lossy().to_string();
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();

    let format = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("unknown")
        .to_uppercase();

    let file_size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    let tagged =
        lofty::read_from_path(path).map_err(|e| format!("lofty error on {}: {}", file_path, e))?;

    let duration = tagged.properties().duration().as_secs_f64();

    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());

    let lyrics: Option<String> = if let Some(t) = &tag {
        if let Some(item) = t.get(&ItemKey::Lyrics) {
            if let Some(val) = item.value().text() {
                let txt = val.to_string();
                if txt.trim().is_empty() {
                    None
                } else {
                    Some(txt)
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let (title, artist, album, album_artist, genre, year, track_number) = if let Some(t) = tag {
        (
            t.title()
                .map(|s| s.to_string())
                .unwrap_or_else(|| stem_from_path(path)),
            t.artist()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "Unknown Artist".to_string()),
            t.album()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "Unknown Album".to_string()),
            t.get_string(&ItemKey::AlbumArtist)
                .map(|s| s.to_string())
                .unwrap_or_else(|| "Unknown Artist".to_string()),
            t.genre().map(|s| s.to_string()).unwrap_or_default(),
            t.year()
                .or_else(|| t.get_string(&ItemKey::Year).and_then(|s| s.parse::<u32>().ok()))
                .or_else(|| t.get_string(&ItemKey::RecordingDate).and_then(|d| d.chars().take(4).collect::<String>().parse::<u32>().ok())),
            t.track(),
        )
    } else {
        (
            stem_from_path(path),
            "Unknown Artist".to_string(),
            "Unknown Album".to_string(),
            "Unknown Artist".to_string(),
            String::new(),
            None,
            None,
        )
    };

    let file_metadata = fs::metadata(path).ok();
    // Prefer file creation time (btime / date added to disk) over modified time,
    // so editing ID3 tags or online enrichment doesn't mark old tracks as "new discoveries".
    let date_added = file_metadata
        .as_ref()
        .and_then(|m| m.created().ok())
        .or_else(|| file_metadata.as_ref().and_then(|m| m.modified().ok()))
        .map(|t| t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs())
        .unwrap_or_default();

    let id_seed = if title != "Unknown Title" || artist != "Unknown Artist" {
        format!("{}|{}|{}|{:.0}", title, artist, album, duration)
    } else {
        // Fallback to filename for unknown tracks to avoid collisions
        file_name.clone()
    };
    let id = format!("{:x}", hash_string(&id_seed));

    let lyrics = lyrics.map(|raw| clean_lrc_tags(&raw));

    let source_id = tag.and_then(|t| {
        t.get(&ItemKey::Comment)
            .and_then(|item| item.value().text())
            .and_then(|txt| {
                txt.lines().find(|l| l.starts_with("mws-id:")).map(|l| l[7..].to_string())
            })
    });

    let provider = tag.and_then(|t| {
        t.get(&ItemKey::Comment)
            .and_then(|item| item.value().text())
            .and_then(|txt| {
                txt.lines().find(|l| l.starts_with("mws-provider:")).map(|l| l[13..].to_string())
            })
    });

    Ok(Track {
        id,
        title,
        artist,
        album,
        album_artist,
        genre,
        year,
        duration,
        track_number,
        file_path,
        file_name,
        file_size,
        format,
        lyrics,
        date_added,
        source_id,
        provider,
        cover_art: None,
    })
}

fn stem_from_path(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Unknown".to_string())
}

fn get_shared_http_client(app_handle: &tauri::AppHandle) -> reqwest::Client {
    if let Some(state) = app_handle.try_state::<AppState>() {
        if let Ok(mut client_opt) = state.http_client.lock() {
            if let Some(client) = client_opt.as_ref() {
                return client.clone();
            }
            let client = reqwest::Client::builder()
                .pool_idle_timeout(std::time::Duration::from_secs(90))
                .pool_max_idle_per_host(10)
                .timeout(std::time::Duration::from_secs(30))
                .http2_prior_knowledge()
                .build()
                .unwrap_or_default();
            *client_opt = Some(client.clone());
            return client;
        }
    }
    // Fallback
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

fn get_mewsic_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("Mewsic");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Mewsic");
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(data_home) = std::env::var("XDG_DATA_HOME") {
            return PathBuf::from(data_home).join("mewsic");
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".local").join("share").join("mewsic");
        }
    }
    PathBuf::from("Mewsic")
}

fn get_mewsic_bin_dir() -> PathBuf {
    get_mewsic_data_dir().join("bin")
}

fn get_mewsic_plugins_dir() -> PathBuf {
    get_mewsic_data_dir().join("plugins")
}

fn get_mewsic_covers_dir() -> PathBuf {
    get_mewsic_data_dir().join("cache").join("covers")
}

fn get_mewsic_webview_dir() -> PathBuf {
    get_mewsic_data_dir().join("webview")
}

fn move_file_or_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !src.exists() {
        return Ok(());
    }

    if src.is_dir() {
        if !dst.exists() {
            if fs::rename(src, dst).is_ok() {
                return Ok(());
            }
        }
        fs::create_dir_all(dst)?;
        if let Ok(entries) = fs::read_dir(src) {
            for entry in entries.flatten() {
                let entry_path = entry.path();
                let target_path = dst.join(entry.file_name());
                let _ = move_file_or_dir(&entry_path, &target_path);
            }
        }
        let _ = fs::remove_dir_all(src);
    } else {
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if dst.exists() {
            let _ = fs::remove_file(dst);
        }
        if fs::rename(src, dst).is_err() {
            fs::copy(src, dst)?;
            let _ = fs::remove_file(src);
        }
    }
    Ok(())
}

fn migrate_legacy_data() {
    let mewsic_dir = get_mewsic_data_dir();
    let bin_dir = get_mewsic_bin_dir();
    let plugins_dir = get_mewsic_plugins_dir();
    let covers_dir = get_mewsic_covers_dir();
    let webview_dir = get_mewsic_webview_dir();

    // Ensure all centralized target directories exist
    let _ = fs::create_dir_all(&bin_dir);
    let _ = fs::create_dir_all(&plugins_dir);
    let _ = fs::create_dir_all(&covers_dir);
    let _ = fs::create_dir_all(&webview_dir);

    // 1. Move loose binaries in Mewsic root into bin/
    let yt_names = ["yt-dlp.exe", "yt-dlp", "yt-dlp_macos"];
    let ff_names = [
        "ffmpeg.exe",
        "ffmpeg",
        "ffmpeg-win32-x64",
        "ffmpeg-darwin-x64",
        "ffmpeg-linux-x64",
    ];

    for name in &yt_names {
        let loose_yt = mewsic_dir.join(name);
        if loose_yt.exists() && loose_yt.is_file() {
            let target = bin_dir.join(if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" });
            let _ = move_file_or_dir(&loose_yt, &target);
        }
    }

    for name in &ff_names {
        let loose_ff = mewsic_dir.join(name);
        if loose_ff.exists() && loose_ff.is_file() {
            let target = bin_dir.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
            let _ = move_file_or_dir(&loose_ff, &target);
        }
    }

    // 2. Platform-specific legacy directory migrations
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let old_roaming = PathBuf::from(&appdata).join("dev.xeoniii.mewsic");
            if old_roaming.exists() {
                let old_plugins = old_roaming.join("plugins");
                if old_plugins.exists() {
                    let _ = move_file_or_dir(&old_plugins, &plugins_dir);
                }
                for _ in 0..5 {
                    if fs::remove_dir_all(&old_roaming).is_ok() || !old_roaming.exists() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }

        if let Ok(localappdata) = std::env::var("LOCALAPPDATA") {
            let old_local = PathBuf::from(&localappdata).join("dev.xeoniii.mewsic");
            if old_local.exists() {
                let old_covers = old_local.join("covers");
                if old_covers.exists() {
                    let _ = move_file_or_dir(&old_covers, &covers_dir);
                }

                let old_ebwebview = old_local.join("EBWebView");
                if old_ebwebview.exists() {
                    let target_ebwebview = webview_dir.join("EBWebView");
                    let _ = move_file_or_dir(&old_ebwebview, &target_ebwebview);
                }

                for _ in 0..5 {
                    if fs::remove_dir_all(&old_local).is_ok() || !old_local.exists() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            let home_path = PathBuf::from(home);
            // macOS legacy
            let old_mac_app_support = home_path
                .join("Library")
                .join("Application Support")
                .join("dev.xeoniii.mewsic");
            if old_mac_app_support.exists() {
                let old_plugins = old_mac_app_support.join("plugins");
                if old_plugins.exists() {
                    let _ = move_file_or_dir(&old_plugins, &plugins_dir);
                }
                let _ = fs::remove_dir_all(&old_mac_app_support);
            }
            let old_mac_caches = home_path
                .join("Library")
                .join("Caches")
                .join("dev.xeoniii.mewsic");
            if old_mac_caches.exists() {
                let old_covers = old_mac_caches.join("covers");
                if old_covers.exists() {
                    let _ = move_file_or_dir(&old_covers, &covers_dir);
                }
                let _ = fs::remove_dir_all(&old_mac_caches);
            }

            // Linux legacy
            let old_linux_config = home_path.join(".config").join("dev.xeoniii.mewsic");
            if old_linux_config.exists() {
                let old_plugins = old_linux_config.join("plugins");
                if old_plugins.exists() {
                    let _ = move_file_or_dir(&old_plugins, &plugins_dir);
                }
                let _ = fs::remove_dir_all(&old_linux_config);
            }
            let old_linux_cache = home_path.join(".cache").join("dev.xeoniii.mewsic");
            if old_linux_cache.exists() {
                let old_covers = old_linux_cache.join("covers");
                if old_covers.exists() {
                    let _ = move_file_or_dir(&old_covers, &covers_dir);
                }
                let _ = fs::remove_dir_all(&old_linux_cache);
            }
        }
    }
}

#[tauri::command]
fn get_app_paths(app_handle: tauri::AppHandle) -> Result<AppPaths, String> {
    let music_home = app_handle.path().audio_dir().map_err(|e| e.to_string())?;
    let base = music_home.join("Mewsic");

    let music_dir = base.join("Music");
    let playlists_dir = base.join("Playlists");
    let covers_dir = get_mewsic_covers_dir();

    fs::create_dir_all(&music_dir).map_err(|e| format!("Cannot create music dir: {}", e))?;
    fs::create_dir_all(&playlists_dir)
        .map_err(|e| format!("Cannot create playlists dir: {}", e))?;
    fs::create_dir_all(&covers_dir).map_err(|e| format!("Cannot create covers dir: {}", e))?;

    if let Ok(mut lock) = COVERS_CACHE_DIR.lock() {
        *lock = Some(covers_dir.clone());
    }

    Ok(AppPaths {
        music_dir: music_dir.to_string_lossy().to_string(),
        playlists_dir: playlists_dir.to_string_lossy().to_string(),
        covers_dir: covers_dir.to_string_lossy().to_string(),
    })
}

#[tauri::command]
fn get_downloads_dir(app_handle: tauri::AppHandle) -> Result<String, String> {
    app_handle
        .path()
        .download_dir()
        .map(|p| p.to_string_lossy().to_string())
        .map_err(|e| e.to_string())
}

fn load_plugin_from_zip(path: &Path) -> Result<PluginData, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;

    let mut manifest_index = None;
    let mut folder_prefix = String::new();

    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if name == "manifest.json" {
            manifest_index = Some(i);
            folder_prefix = String::new();
            break;
        } else if name.ends_with("/manifest.json") {
            let parts: Vec<&str> = name.split('/').filter(|s| !s.is_empty()).collect();
            if parts.len() == 2 {
                folder_prefix = format!("{}/", parts[0]);
                manifest_index = Some(i);
            }
        }
    }

    let manifest_idx = manifest_index.ok_or_else(|| "Missing manifest.json in plugin archive".to_string())?;

    let manifest_str = {
        let mut entry = archive.by_index(manifest_idx).map_err(|e| e.to_string())?;
        let mut s = String::new();
        entry.read_to_string(&mut s).map_err(|e| e.to_string())?;
        s
    };

    let manifest: serde_json::Value = serde_json::from_str(&manifest_str)
        .map_err(|e| format!("Invalid manifest.json: {}", e))?;

    let file_stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let id = manifest
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or(file_stem);

    let js_content = {
        let js_path = format!("{}plugin.js", folder_prefix);
        if let Ok(mut entry) = archive.by_name(&js_path) {
            let mut s = String::new();
            if entry.read_to_string(&mut s).is_ok() {
                Some(s)
            } else {
                None
            }
        } else {
            None
        }
    };

    let css_content = {
        let css_path = format!("{}styles.css", folder_prefix);
        if let Ok(mut entry) = archive.by_name(&css_path) {
            let mut s = String::new();
            if entry.read_to_string(&mut s).is_ok() {
                Some(s)
            } else {
                None
            }
        } else {
            None
        }
    };

    Ok(PluginData {
        id,
        manifest,
        js_content,
        css_content,
    })
}

fn load_plugin_from_dir(path: &Path) -> Result<PluginData, String> {
    let mut manifest_path = path.join("manifest.json");
    let mut base_dir = path.to_path_buf();

    if !manifest_path.exists() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                let sub_path = entry.path();
                if sub_path.is_dir() && sub_path.join("manifest.json").exists() {
                    manifest_path = sub_path.join("manifest.json");
                    base_dir = sub_path;
                    break;
                }
            }
        }
    }

    if !manifest_path.exists() {
        return Err("Missing manifest.json in plugin directory".to_string());
    }

    let manifest_str = fs::read_to_string(&manifest_path).map_err(|e| e.to_string())?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest_str)
        .map_err(|e| format!("Invalid manifest.json: {}", e))?;

    let dir_name = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let id = manifest
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or(dir_name);

    let js_content = fs::read_to_string(base_dir.join("plugin.js")).ok();
    let css_content = fs::read_to_string(base_dir.join("styles.css")).ok();

    Ok(PluginData {
        id,
        manifest,
        js_content,
        css_content,
    })
}

#[tauri::command]
async fn get_plugins(_app_handle: tauri::AppHandle) -> Result<Vec<PluginData>, String> {
    let plugins_dir = get_mewsic_plugins_dir();

    if !plugins_dir.exists() {
        if let Err(e) = fs::create_dir_all(&plugins_dir) {
            eprintln!("[PluginLoader] Failed to create plugins directory: {}", e);
            return Ok(vec![]);
        }
    }

    let mut plugins = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    if let Ok(entries) = fs::read_dir(&plugins_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let ext = path.extension().and_then(|s| s.to_str()).map(|s| s.to_lowercase());
                if ext == Some("zip".into()) || ext == Some("mewsic".into()) {
                    match load_plugin_from_zip(&path) {
                        Ok(plugin) => {
                            if seen_ids.insert(plugin.id.clone()) {
                                plugins.push(plugin);
                            }
                        }
                        Err(e) => {
                            eprintln!("[PluginLoader] Failed to load zip plugin {}: {}", path.display(), e);
                        }
                    }
                }
            } else if path.is_dir() {
                match load_plugin_from_dir(&path) {
                    Ok(plugin) => {
                        if seen_ids.insert(plugin.id.clone()) {
                            plugins.push(plugin);
                        }
                    }
                    Err(_) => {
                        // Directory is not a plugin (e.g. temporary folder or unrelated directory)
                    }
                }
            }
        }
    }

    Ok(plugins)
}

#[tauri::command]
async fn delete_plugin(_app_handle: tauri::AppHandle, plugin_id: String) -> Result<(), String> {
    let plugins_dir = get_mewsic_plugins_dir();

    if !plugins_dir.exists() {
        return Err("Plugins directory not found".into());
    }

    let mut deleted = false;

    if let Ok(entries) = fs::read_dir(&plugins_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let ext = path.extension().and_then(|s| s.to_str()).map(|s| s.to_lowercase());
                if ext == Some("zip".into()) || ext == Some("mewsic".into()) {
                    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                    let matches_stem = stem == plugin_id;
                    let matches_manifest_id = load_plugin_from_zip(&path)
                        .map(|p| p.id == plugin_id)
                        .unwrap_or(false);

                    if matches_stem || matches_manifest_id {
                        if fs::remove_file(&path).is_ok() {
                            deleted = true;
                        }
                    }
                }
            } else if path.is_dir() {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                let matches_stem = stem == plugin_id
                    || stem == format!("{}.mewsic", plugin_id)
                    || stem == format!("{}.zip", plugin_id);
                let matches_manifest_id = load_plugin_from_dir(&path)
                    .map(|p| p.id == plugin_id)
                    .unwrap_or(false);

                if matches_stem || matches_manifest_id {
                    if fs::remove_dir_all(&path).is_ok() {
                        deleted = true;
                    }
                }
            }
        }
    }

    if deleted {
        Ok(())
    } else {
        Err("Plugin not found".into())
    }
}

#[tauri::command]
fn get_plugins_dir(_app_handle: tauri::AppHandle) -> Result<String, String> {
    let plugins_dir = get_mewsic_plugins_dir();
    if !plugins_dir.exists() {
        fs::create_dir_all(&plugins_dir).map_err(|e| e.to_string())?;
    }
    Ok(plugins_dir.to_string_lossy().to_string())
}

#[tauri::command]
async fn install_plugin_from_path(_app_handle: tauri::AppHandle, path: String) -> Result<(), String> {
    let src = PathBuf::from(&path);
    if !src.exists() {
        return Err("Source file or folder does not exist".into());
    }

    let plugins_dir = get_mewsic_plugins_dir();
    fs::create_dir_all(&plugins_dir).map_err(|e| e.to_string())?;

    fn copy_dir(src: &PathBuf, dst: &PathBuf) -> std::io::Result<()> {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_dir() {
                copy_dir(&entry.path(), &dst.join(entry.file_name()))?;
            } else {
                fs::copy(entry.path(), dst.join(entry.file_name()))?;
            }
        }
        Ok(())
    }

    if src.is_file() {
        let plugin = load_plugin_from_zip(&src)
            .map_err(|e| format!("Invalid plugin archive: {}", e))?;

        let file_name = src.file_name().unwrap_or_default().to_string_lossy().to_string();
        let target_name = if file_name.ends_with(".mewsic") {
            format!("{}.zip", file_name.trim_end_matches(".mewsic"))
        } else if !file_name.ends_with(".zip") {
            format!("{}.zip", file_name)
        } else {
            file_name
        };

        let dest = plugins_dir.join(&target_name);
        if dest.exists() && src != dest {
            fs::remove_file(&dest).map_err(|e| e.to_string())?;
        }
        let folder_conflict = plugins_dir.join(&plugin.id);
        if folder_conflict.exists() && folder_conflict.is_dir() {
            let _ = fs::remove_dir_all(&folder_conflict);
        }

        if src != dest {
            fs::copy(&src, &dest).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }

    if src.is_dir() {
        load_plugin_from_dir(&src)
            .map_err(|e| format!("Invalid plugin directory: {}", e))?;

        let dest = plugins_dir.join(src.file_name().unwrap_or_default());
        if dest.exists() && src != dest {
            fs::remove_dir_all(&dest).map_err(|e| e.to_string())?;
        }
        if src != dest {
            copy_dir(&src, &dest).map_err(|e| e.to_string())?;
        }
        return Ok(());
    }

    Err("Path must be a plugin folder or a .zip archive".into())
}


#[tauri::command]
fn show_in_folder(path: String) -> Result<(), String> {
    let path_buf = std::path::PathBuf::from(&path);
    if !path_buf.exists() {
        return Err("Path does not exist".to_string());
    }

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&path)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn import_files(sources: Vec<String>, target_dir: String) -> Result<u32, String> {
    let target = Path::new(&target_dir);
    if !target.exists() {
        fs::create_dir_all(target).map_err(|e| e.to_string())?;
    }

    let mut imported = 0;
    for src_path in sources {
        let src = Path::new(&src_path);
        if src.is_file() {
            if let Some(file_name) = src.file_name() {
                let dest = target.join(file_name);
                // Don't overwrite if it exists to be safe
                if !dest.exists() {
                    if let Err(e) = fs::copy(src, dest) {
                        eprintln!("Failed to copy {}: {}", src_path, e);
                    } else {
                        imported += 1;
                    }
                }
            }
        }
    }
    Ok(imported)
}

#[tauri::command]
async fn scan_music_directory(dir_path: String) -> Result<ScanResult, String> {
    let root = PathBuf::from(&dir_path);
    if !root.exists() {
        return Err(format!("Directory does not exist: {}", dir_path));
    }

    let entries: Vec<_> = WalkDir::new(&root)
        .follow_links(true)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !name.starts_with('.') && name != "node_modules" && name != "vendor"
        })
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .collect();

    let mut tracks = Vec::with_capacity(entries.len());
    let mut errors = Vec::new();

    let results: Vec<_> = entries
        .par_iter()
        .map(|entry| {
            let path = entry.path();
            if is_audio_file(path) {
                match parse_track(path) {
                    Ok(track) => (Some(track), None),
                    Err(e) => (None, Some(e)),
                }
            } else {
                (None, None)
            }
        })
        .collect();

    for (t, e) in results {
        if let Some(track) = t {
            tracks.push(track);
        }
        if let Some(err) = e {
            errors.push(err);
        }
    }

    let mut tracks = tracks;

    tracks.sort_by(|a, b| {
        a.artist
            .cmp(&b.artist)
            .then(a.album.cmp(&b.album))
            .then(a.track_number.cmp(&b.track_number))
            .then(a.title.cmp(&b.title))
            .then(a.id.cmp(&b.id))
    });

    let total = tracks.len();
    Ok(ScanResult {
        tracks,
        total,
        errors,
    })
}

#[tauri::command]
async fn get_track_metadata(file_path: String) -> Result<Track, String> {
    parse_track(Path::new(&file_path))
}

#[tauri::command]
async fn list_playlists(playlists_dir: String) -> Result<Vec<Playlist>, String> {
    let root = PathBuf::from(&playlists_dir);
    if !root.exists() {
        return Ok(vec![]);
    }

    let mut playlists = Vec::new();

    for entry in fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
    {
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("json") {
            if let Ok(content) = fs::read_to_string(&path) {
                if let Ok(mut pl) = serde_json::from_str::<Playlist>(&content) {
                    pl.file_path = path.to_string_lossy().to_string();
                    playlists.push(pl);
                }
            }
        }
    }

    playlists.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(playlists)
}

#[tauri::command]
async fn create_playlist(playlists_dir: String, name: String) -> Result<Playlist, String> {
    use std::time::{SystemTime, UNIX_EPOCH};

    let created_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let id = format!("{:x}", hash_string(&format!("{}{}", name, created_at)));

    let safe_name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe_name = safe_name.trim().to_string();

    let file_path = PathBuf::from(&playlists_dir).join(format!("{}.json", safe_name));

    if file_path.exists() {
        return Err("A playlist with this name already exists".to_string());
    }

    let playlist = Playlist {
        id,
        name,
        file_path: file_path.to_string_lossy().to_string(),
        track_ids: vec![],
        created_at,
        tracks: None,
        cover_art: None,
    };

    let manifest = serde_json::to_string_pretty(&playlist).map_err(|e| e.to_string())?;
    fs::write(&file_path, manifest).map_err(|e| e.to_string())?;

    Ok(playlist)
}

#[tauri::command]
async fn delete_track(_app_handle: tauri::AppHandle, file_path: String) -> Result<(), String> {
    let path = PathBuf::from(&file_path);
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Failed to delete file: {}", e))?;
    }

    // Also delete associated sidecars (.elrc, .lrc)
    let elrc_path = path.with_extension("elrc");
    if elrc_path.exists() {
        let _ = fs::remove_file(elrc_path);
    }
    let lrc_path = path.with_extension("lrc");
    if lrc_path.exists() {
        let _ = fs::remove_file(lrc_path);
    }


    Ok(())
}

#[tauri::command]
async fn save_playlist(playlist: Playlist) -> Result<(), String> {
    let path = PathBuf::from(&playlist.file_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let manifest = serde_json::to_string_pretty(&playlist).map_err(|e| e.to_string())?;
    fs::write(path, manifest).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn rename_playlist(mut playlist: Playlist, new_name: String) -> Result<Playlist, String> {
    let old_path = PathBuf::from(&playlist.file_path);
    if !old_path.exists() {
        return Err("Original playlist file not found".to_string());
    }

    let parent = old_path.parent().ok_or("Could not find playlist directory")?;
    
    // Sanitize name for filesystem
    let safe_name: String = new_name
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-' || *c == '_')
        .collect();
    
    let new_path = parent.join(format!("{}.json", safe_name));
    
    if new_path.exists() && new_path != old_path {
        return Err("A playlist with this name already exists".to_string());
    }

    // Update internal data
    playlist.name = new_name;
    playlist.file_path = new_path.to_string_lossy().to_string();

    // Perform rename/write
    let manifest = serde_json::to_string_pretty(&playlist).map_err(|e| e.to_string())?;
    fs::write(&new_path, manifest).map_err(|e| e.to_string())?;
    
    if new_path != old_path {
        fs::remove_file(old_path).map_err(|e| format!("Failed to remove old file: {}", e))?;
    }

    Ok(playlist)
}

#[tauri::command]
async fn delete_playlist(file_path: String) -> Result<(), String> {
    let path = PathBuf::from(&file_path);
    if path.exists() {
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn import_playlist(playlists_dir: String, source_path: String) -> Result<Playlist, String> {
    let source = PathBuf::from(&source_path);
    let content = fs::read_to_string(&source).map_err(|e| format!("Cannot read source: {}", e))?;
    let mut pl = serde_json::from_str::<Playlist>(&content)
        .map_err(|e| format!("Invalid playlist JSON: {}", e))?;

    let safe_name: String = pl
        .name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe_name = safe_name.trim().to_string();

    let target_path = PathBuf::from(&playlists_dir).join(format!("{}.json", safe_name));

    pl.file_path = target_path.to_string_lossy().to_string();

    let manifest = serde_json::to_string_pretty(&pl).map_err(|e| e.to_string())?;
    fs::write(&target_path, manifest).map_err(|e| e.to_string())?;

    Ok(pl)
}

#[tauri::command]
async fn harbour_search(
    app_handle: tauri::AppHandle,
    _state: tauri::State<'_, HarbourState>,
    query: String,
    provider: String,
) -> Result<Vec<HarbourSearchResult>, String> {
    match provider.as_str() {
        "jiosaavn" => search_jiosaavn(app_handle, query).await,
        "itunes" => search_itunes(app_handle, query).await,
        "youtube" => search_youtube_direct(app_handle, query).await,
        "soundcloud" => search_soundcloud(app_handle, query).await,
        _ => Err(format!("Provider {} not supported", provider)),
    }
}

fn clean_artist_name(artist: &str) -> String {
    let mut s = artist.trim();
    if let Some(pos) = s.find('·').or_else(|| s.find('•')) {
        s = s[..pos].trim();
    }
    s.replace("&quot;", "\"")
     .replace("&amp;", "&")
     .replace("&#039;", "'")
     .trim()
     .to_string()
}

async fn search_jiosaavn(app_handle: tauri::AppHandle, query: String) -> Result<Vec<HarbourSearchResult>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap_or_default();
    let search_url = format!("https://www.jiosaavn.com/api.php?__call=autocomplete.get&_format=json&_marker=0&cc=in&includeMetaTags=1&query={}", urlencoding::encode(&query));

    let resp = client
        .get(search_url)
        .header(reqwest::header::USER_AGENT, "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        .send()
        .await
        .map_err(|e| format!("JioSaavn search failed: {}", e))?;

    let resp_text = resp.text().await.unwrap_or_default();
    let data: serde_json::Value = match serde_json::from_str(&resp_text) {
        Ok(v) => v,
        Err(_) => return youtube_search_fallback(app_handle, query).await,
    };
    let mut results = Vec::new();

    if let Some(songs) = data["songs"]["data"].as_array() {
        for s in songs {
            let cover_art = s["image"]
                .as_str()
                .unwrap_or_default()
                .replace("50x50", "150x150");

            let raw_desc = s["description"].as_str().unwrap_or_default();
            let raw_artist = s["more_info"]["primary_artists"]
                .as_str()
                .filter(|a| !a.trim().is_empty())
                .or_else(|| s["more_info"]["singers"].as_str().filter(|a| !a.trim().is_empty()))
                .or_else(|| s["more_info"]["music"].as_str().filter(|a| !a.trim().is_empty()))
                .unwrap_or(raw_desc);

            let artist = clean_artist_name(raw_artist);

            // Extract album: prefer more_info.album, else part after '·' in description
            let raw_album = s["more_info"]["album"].as_str().unwrap_or_default();
            let album = if !raw_album.trim().is_empty() {
                clean_artist_name(raw_album)
            } else if let Some(pos) = raw_desc.find('·').or_else(|| raw_desc.find('•')) {
                clean_artist_name(&raw_desc[pos + '·'.len_utf8()..])
            } else {
                String::new()
            };

            let year = s["more_info"]["year"]
                .as_i64()
                .map(|y| y as i32)
                .or_else(|| s["more_info"]["year"].as_str().and_then(|y| y.parse::<i32>().ok()))
                .or_else(|| s["year"].as_i64().map(|y| y as i32))
                .or_else(|| s["year"].as_str().and_then(|y| y.parse::<i32>().ok()));
            let genre = s["more_info"]["genre"]
                .as_str()
                .map(|g| clean_artist_name(g));

            results.push(HarbourSearchResult {
                id: s["id"].as_str().unwrap_or_default().to_string(),
                title: s["title"].as_str().unwrap_or_default().replace("&quot;", "\"").replace("&amp;", "&").replace("&#039;", "'"),
                artist,
                album,
                duration: 0.0,
                cover_art,
                url: s["url"].as_str().unwrap_or_default().to_string(),
                preview_url: s["more_info"]["vlink"].as_str().map(|v| v.to_string()),
                year,
                genre,
            });
        }
    }
    
    if results.is_empty() {
        return youtube_search_fallback(app_handle, query).await;
    }
    
    Ok(results)
}

async fn search_itunes(app_handle: tauri::AppHandle, query: String) -> Result<Vec<HarbourSearchResult>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap_or_default();

    let clean_q = clean_artist_name(&query);
    let final_query = if clean_q.is_empty() { query.clone() } else { clean_q };

    let search_url = format!(
        "https://itunes.apple.com/search?term={}&entity=song&limit=30",
        urlencoding::encode(&final_query)
    );

    let mut resp_text = String::new();
    for attempt in 0..3 {
        match client
            .get(&search_url)
            .header(reqwest::header::USER_AGENT, "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
            .send()
            .await
        {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    if let Ok(text) = resp.text().await {
                        resp_text = text;
                        break;
                    }
                } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.as_u16() == 403 || status.as_u16() == 503 {
                    // Backoff for rate limits
                    std::thread::sleep(std::time::Duration::from_millis(400 * (attempt + 1)));
                }
            }
            Err(_) => {
                if attempt == 2 {
                    return youtube_search_fallback(app_handle, query).await;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
    }

    if resp_text.trim().is_empty() {
        // If iTunes was blank or rate limited, try JioSaavn as first fallback before YouTube
        if let Ok(saavn_results) = search_jiosaavn(app_handle.clone(), query.clone()).await {
            if !saavn_results.is_empty() {
                return Ok(saavn_results);
            }
        }
        return youtube_search_fallback(app_handle, query).await;
    }

    let data: serde_json::Value = match serde_json::from_str(&resp_text) {
        Ok(v) => v,
        Err(_) => {
            if let Ok(saavn_results) = search_jiosaavn(app_handle.clone(), query.clone()).await {
                if !saavn_results.is_empty() {
                    return Ok(saavn_results);
                }
            }
            return youtube_search_fallback(app_handle, query).await;
        }
    };

    let mut results = Vec::new();

    if let Some(tracks) = data["results"].as_array() {
        for t in tracks {
            let cover_art = t["artworkUrl100"]
                .as_str()
                .unwrap_or_default()
                .replace("100x100", "200x200");
            let genre = t["primaryGenreName"].as_str().map(|s| s.to_string());
            let year = t["releaseDate"].as_str().and_then(|d| {
                if d.len() >= 4 {
                    d[0..4].parse::<i32>().ok()
                } else {
                    None
                }
            });
            results.push(HarbourSearchResult {
                id: t["trackId"].as_i64().unwrap_or(0).to_string(),
                title: t["trackName"].as_str().unwrap_or_default().to_string(),
                artist: t["artistName"].as_str().unwrap_or_default().to_string(),
                album: t["collectionName"].as_str().unwrap_or_default().to_string(),
                duration: (t["trackTimeMillis"].as_f64().unwrap_or(0.0) / 1000.0),
                cover_art,
                url: t["trackViewUrl"].as_str().unwrap_or_default().to_string(),
                preview_url: t["previewUrl"].as_str().map(|v| v.to_string()),
                year,
                genre,
            });
        }
    }

    if results.is_empty() {
        if let Ok(saavn_results) = search_jiosaavn(app_handle.clone(), query.clone()).await {
            if !saavn_results.is_empty() {
                return Ok(saavn_results);
            }
        }
        return youtube_search_fallback(app_handle, query).await;
    }

    Ok(results)
}

async fn get_yt_dlp_path(app_handle: &tauri::AppHandle) -> PathBuf {
    let bin_name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };

    // 1. Prioritize user updated / centralized bin directory: %APPDATA%\Mewsic\bin
    let bin_dir = get_mewsic_bin_dir();
    let bin_file = bin_dir.join(bin_name);
    if bin_file.exists() {
        return bin_file;
    }

    // 2. Check alongside current executable (local dev / portable bundle)
    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(exe_dir) = current_exe.parent() {
            let next_to_exe = exe_dir.join("bin").join(bin_name);
            if next_to_exe.exists() {
                return next_to_exe;
            }
            let direct_exe = exe_dir.join(bin_name);
            if direct_exe.exists() {
                return direct_exe;
            }
            let res_bin = exe_dir.join("resources").join("bin").join(bin_name);
            if res_bin.exists() {
                return res_bin;
            }
        }
    }

    // 3. Check bundled resource directory (installed app / packaged bundle)
    if let Ok(resource_dir) = app_handle.path().resource_dir() {
        let bundled = resource_dir.join("bin").join(bin_name);
        if bundled.exists() {
            return bundled;
        }
        let bundled_direct = resource_dir.join(bin_name);
        if bundled_direct.exists() {
            return bundled_direct;
        }
    }

    // 4. Loose fallback in Mewsic root if not yet migrated
    let loose = get_mewsic_data_dir().join(bin_name);
    if loose.exists() {
        return loose;
    }

    bin_file
}

async fn get_ffmpeg_path(app_handle: &tauri::AppHandle) -> PathBuf {
    let bin_name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };

    // 1. Prioritize user updated / centralized bin directory: %APPDATA%\Mewsic\bin
    let bin_dir = get_mewsic_bin_dir();
    let bin_file = bin_dir.join(bin_name);
    if bin_file.exists() {
        return bin_file;
    }

    // 2. Check alongside current executable
    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(exe_dir) = current_exe.parent() {
            let next_to_exe = exe_dir.join("bin").join(bin_name);
            if next_to_exe.exists() {
                return next_to_exe;
            }
            let direct_exe = exe_dir.join(bin_name);
            if direct_exe.exists() {
                return direct_exe;
            }
            let res_bin = exe_dir.join("resources").join("bin").join(bin_name);
            if res_bin.exists() {
                return res_bin;
            }
        }
    }

    // 3. Check bundled resource directory
    if let Ok(resource_dir) = app_handle.path().resource_dir() {
        let bundled = resource_dir.join("bin").join(bin_name);
        if bundled.exists() {
            return bundled;
        }
        let bundled_direct = resource_dir.join(bin_name);
        if bundled_direct.exists() {
            return bundled_direct;
        }
    }

    // 4. Loose fallback in Mewsic root if not yet migrated
    let loose = get_mewsic_data_dir().join(bin_name);
    if loose.exists() {
        return loose;
    }

    bin_file
}

async fn download_file_with_progress(
    app_handle: &tauri::AppHandle,
    url: &str,
    path: &Path,
    event_name: &str,
) -> Result<(), String> {
    use futures_util::StreamExt;
    use std::io::Write;

    let client = reqwest::Client::new();
    let response = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
        .send()
        .await
        .map_err(|e| format!("Download failed: {}", e))?;

    let total_size = response.content_length().unwrap_or(0);

    let mut file = fs::File::create(path).map_err(|e| format!("Failed to create file: {}", e))?;
    let mut downloaded: u64 = 0;
    let mut stream = response.bytes_stream();

    let mut last_emit = 0.0;

    while let Some(item) = stream.next().await {
        let chunk = item.map_err(|e| format!("Error while downloading: {}", e))?;
        file.write_all(&chunk).map_err(|e| format!("Error while writing to file: {}", e))?;
        downloaded += chunk.len() as u64;

        if total_size > 0 {
            let progress = (downloaded as f64 / total_size as f64) * 100.0;
            // Only emit if progress changed by at least 1% to avoid spamming
            if progress - last_emit >= 1.0 || progress >= 100.0 {
                app_handle
                    .emit(event_name, progress)
                    .map_err(|e| e.to_string())?;
                last_emit = progress;
            }
        }
    }

    Ok(())
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct HarbourDependencyStatus {
    yt_dlp_version: String,
    ffmpeg_version: String,
    yt_dlp_updated: bool,
    ffmpeg_updated: bool,
    is_updating: bool,
    current_status: String,
    message: String,
}

fn get_binary_version(bin_path: &Path, args: &[&str]) -> Option<String> {
    if !bin_path.exists() {
        return None;
    }
    let mut cmd = std::process::Command::new(bin_path);
    cmd.args(args);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    if let Ok(output) = cmd.output() {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let first_line = s.lines().next().unwrap_or("").trim().to_string();
            if !first_line.is_empty() {
                return Some(first_line);
            }
        }
    }
    None
}

async fn download_and_install_ytdlp(app_handle: &tauri::AppHandle) -> Result<PathBuf, String> {
    let bin_dir = get_mewsic_bin_dir();
    fs::create_dir_all(&bin_dir).map_err(|e| format!("Failed to create directory: {}", e))?;
    let target_yt = bin_dir.join(if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" });
    let url = if cfg!(target_os = "windows") {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe"
    } else if cfg!(target_os = "macos") {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos"
    } else {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp"
    };

    let tmp_yt = target_yt.with_extension("tmp");
    download_file_with_progress(app_handle, url, &tmp_yt, "harbour-download-progress-ytdlp").await?;

    if target_yt.exists() {
        let _ = fs::remove_file(&target_yt);
    }
    fs::rename(&tmp_yt, &target_yt).map_err(|e| format!("Failed to replace yt-dlp binary: {}", e))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&target_yt).map_err(|e| e.to_string())?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&target_yt, perms).map_err(|e| e.to_string())?;
    }

    Ok(target_yt)
}

async fn download_and_install_ffmpeg(app_handle: &tauri::AppHandle) -> Result<PathBuf, String> {
    let bin_dir = get_mewsic_bin_dir();
    fs::create_dir_all(&bin_dir).map_err(|e| format!("Failed to create directory: {}", e))?;
    let target_ff = bin_dir.join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
    let url = if cfg!(target_os = "windows") {
        "https://github.com/eugeneware/ffmpeg-static/releases/latest/download/ffmpeg-win32-x64"
    } else if cfg!(target_os = "macos") {
        "https://github.com/eugeneware/ffmpeg-static/releases/latest/download/ffmpeg-darwin-x64"
    } else {
        "https://github.com/eugeneware/ffmpeg-static/releases/latest/download/ffmpeg-linux-x64"
    };

    let tmp_ff = target_ff.with_extension("tmp");
    download_file_with_progress(app_handle, url, &tmp_ff, "harbour-download-progress-ffmpeg").await?;

    if target_ff.exists() {
        let _ = fs::remove_file(&target_ff);
    }
    fs::rename(&tmp_ff, &target_ff).map_err(|e| format!("Failed to replace ffmpeg binary: {}", e))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&target_ff).map_err(|e| e.to_string())?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&target_ff, perms).map_err(|e| e.to_string())?;
    }

    Ok(target_ff)
}

#[tauri::command]
async fn get_dependencies_status(app_handle: tauri::AppHandle) -> Result<HarbourDependencyStatus, String> {
    let yt_dlp_path = get_yt_dlp_path(&app_handle).await;
    let ffmpeg_path = get_ffmpeg_path(&app_handle).await;

    let yt_dlp_version = get_binary_version(&yt_dlp_path, &["--version"])
        .unwrap_or_else(|| "Not installed".to_string());

    let ffmpeg_version = get_binary_version(&ffmpeg_path, &["-version"])
        .map(|v| v.split_whitespace().take(3).collect::<Vec<&str>>().join(" "))
        .unwrap_or_else(|| "Not installed".to_string());

    let (is_updating, current_status) = if let Some(state) = app_handle.try_state::<AppState>() {
        let updating = state.is_updating_dependencies.load(Ordering::SeqCst);
        let status = state.dependency_update_status.lock().map(|s| s.clone()).unwrap_or_default();
        (updating, status)
    } else {
        (false, String::new())
    };

    Ok(HarbourDependencyStatus {
        yt_dlp_version,
        ffmpeg_version,
        yt_dlp_updated: false,
        ffmpeg_updated: false,
        is_updating,
        current_status,
        message: "Dependencies checked".to_string(),
    })
}

#[tauri::command]
async fn update_harbour_dependencies(app_handle: tauri::AppHandle) -> Result<HarbourDependencyStatus, String> {
    let state = app_handle.try_state::<AppState>().ok_or("App state not available")?;
    if state.is_updating_dependencies.swap(true, Ordering::SeqCst) {
        return Err("An update is already in progress in the background".to_string());
    }

    struct UpdateGuard<'a>(&'a AppState);
    impl<'a> Drop for UpdateGuard<'a> {
        fn drop(&mut self) {
            self.0.is_updating_dependencies.store(false, Ordering::SeqCst);
            if let Ok(mut status) = self.0.dependency_update_status.lock() {
                *status = String::new();
            }
        }
    }
    let _guard = UpdateGuard(&*state);

    let set_status = |msg: &str| {
        if let Ok(mut s) = state.dependency_update_status.lock() {
            *s = msg.to_string();
        }
        let _ = app_handle.emit("harbour-dependencies-status", msg);
    };

    set_status("Checking yt-dlp for updates...");
    let yt_dlp_path = get_yt_dlp_path(&app_handle).await;
    let initial_yt_version = get_binary_version(&yt_dlp_path, &["--version"]);
    let mut yt_updated = false;

    if yt_dlp_path.exists() {
        let mut cmd = std::process::Command::new(&yt_dlp_path);
        cmd.arg("-U");
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        if let Ok(output) = cmd.output() {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if stdout.contains("Updated yt-dlp") || stdout.contains("Updating to") {
                    yt_updated = true;
                }
            } else {
                set_status("Downloading latest yt-dlp...");
                download_and_install_ytdlp(&app_handle).await?;
                yt_updated = true;
            }
        } else {
            set_status("Downloading latest yt-dlp...");
            download_and_install_ytdlp(&app_handle).await?;
            yt_updated = true;
        }
    } else {
        set_status("Downloading latest yt-dlp...");
        download_and_install_ytdlp(&app_handle).await?;
        yt_updated = true;
    }

    let final_yt_path = get_yt_dlp_path(&app_handle).await;
    let final_yt_version = get_binary_version(&final_yt_path, &["--version"])
        .unwrap_or_else(|| "Latest".to_string());

    if initial_yt_version.as_deref() != Some(&final_yt_version) {
        yt_updated = true;
    }

    set_status("Checking & downloading FFmpeg...");
    let ffmpeg_path = get_ffmpeg_path(&app_handle).await;
    let initial_ff_version = get_binary_version(&ffmpeg_path, &["-version"]);

    download_and_install_ffmpeg(&app_handle).await?;
    let final_ff_path = get_ffmpeg_path(&app_handle).await;
    let final_ff_version = get_binary_version(&final_ff_path, &["-version"])
        .map(|v| v.split_whitespace().take(3).collect::<Vec<&str>>().join(" "))
        .unwrap_or_else(|| "Latest".to_string());

    let ff_updated = initial_ff_version.as_deref() != Some(&final_ff_version);

    set_status("Dependencies up to date!");

    let message = format!(
        "Engine updated successfully. yt-dlp: {}, FFmpeg: {}",
        final_yt_version, final_ff_version
    );

    Ok(HarbourDependencyStatus {
        yt_dlp_version: final_yt_version,
        ffmpeg_version: final_ff_version,
        yt_dlp_updated: yt_updated,
        ffmpeg_updated: ff_updated,
        is_updating: false,
        current_status: String::new(),
        message,
    })
}

#[tauri::command]
async fn ensure_dependencies(app_handle: tauri::AppHandle) -> Result<String, String> {
    let yt_dlp_path = get_yt_dlp_path(&app_handle).await;
    let ffmpeg_path = get_ffmpeg_path(&app_handle).await;

    // If both dependencies already exist (bundled in installer or cached), ready instantly!
    if yt_dlp_path.exists() && ffmpeg_path.exists() {
        return Ok("Dependencies ready".to_string());
    }

    if !yt_dlp_path.exists() {
        download_and_install_ytdlp(&app_handle).await?;
    }

    if !ffmpeg_path.exists() {
        download_and_install_ffmpeg(&app_handle).await?;
    }

    Ok("Dependencies ready".to_string())
}

async fn search_youtube_direct(app_handle: tauri::AppHandle, query: String) -> Result<Vec<HarbourSearchResult>, String> {
    youtube_search_fallback(app_handle, query).await
}

async fn search_soundcloud(app_handle: tauri::AppHandle, query: String) -> Result<Vec<HarbourSearchResult>, String> {
    use std::process::Command;
    let search_query = format!("scsearch20:{}", query);
    let yt_dlp_path = get_yt_dlp_path(&app_handle).await;
    
    let mut cmd = if yt_dlp_path.exists() {
        Command::new(&yt_dlp_path)
    } else {
        Command::new("yt-dlp")
    };
    
    cmd.args([
        "--dump-json",
        "--flat-playlist",
        "--no-playlist",
        "--no-check-certificates",
        "--geo-bypass",
        &search_query
    ]);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }

    let output = cmd.output().map_err(|e| format!("SoundCloud search failed: {}", e))?;

    let body = String::from_utf8_lossy(&output.stdout);
    let mut results = Vec::new();

    for line in body.lines() {
        if let Ok(item) = serde_json::from_str::<serde_json::Value>(line) {
            let title = item["title"]
                .as_str()
                .unwrap_or("Unknown Title")
                .to_string();
            let uploader = item["uploader"]
                .as_str()
                .unwrap_or("Unknown Artist")
                .to_string();

            let (artist, clean_title) = if title.contains(" - ") {
                let parts: Vec<&str> = title.splitn(2, " - ").collect();
                (parts[0].trim().to_string(), parts[1].trim().to_string())
            } else {
                (uploader, title)
            };

            let cover_art = if let Some(thumbs) = item["thumbnails"].as_array() {
                thumbs.last().and_then(|t| t["url"].as_str()).unwrap_or_default().to_string()
            } else {
                String::new()
            };

            let year = item["release_year"]
                .as_i64()
                .map(|y| y as i32)
                .or_else(|| {
                    item["upload_date"]
                        .as_str()
                        .and_then(|d| if d.len() >= 4 { d[0..4].parse::<i32>().ok() } else { None })
                })
                .or_else(|| {
                    item["release_date"]
                        .as_str()
                        .and_then(|d| if d.len() >= 4 { d[0..4].parse::<i32>().ok() } else { None })
                });

            results.push(HarbourSearchResult {
                id: item["id"].as_str().unwrap_or_default().to_string(),
                title: clean_title,
                artist: artist,
                album: "SoundCloud".to_string(),
                duration: item["duration"].as_f64().unwrap_or(0.0),
                cover_art,
                url: item["url"].as_str().unwrap_or_default().to_string(),
                preview_url: None,
                year,
                genre: None,
            });
        }
    }
    Ok(results)
}

async fn youtube_search_fallback(app_handle: tauri::AppHandle, query: String) -> Result<Vec<HarbourSearchResult>, String> {
    use std::process::Command;
    let search_query = format!("ytsearch20:{} official audio", query);
    let yt_dlp_path = get_yt_dlp_path(&app_handle).await;
    
    let mut cmd = if yt_dlp_path.exists() {
        Command::new(&yt_dlp_path)
    } else {
        Command::new("yt-dlp")
    };
    
    cmd.args([
        "--dump-json",
        "--flat-playlist",
        "--no-playlist",
        "--default-search", "ytsearch",
        "--no-check-certificates",
        "--geo-bypass",
        "--extractor-args", "youtube:player-client=ios,android,web",
        &search_query
    ]);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }

    let output = cmd.output().map_err(|e| format!("YouTube search failed: {}", e))?;

    let body = String::from_utf8_lossy(&output.stdout);
    let mut results = Vec::new();

    for line in body.lines() {
        if let Ok(item) = serde_json::from_str::<serde_json::Value>(line) {
            let title = item["title"]
                .as_str()
                .unwrap_or("Unknown Title")
                .to_string();
            let uploader = item["uploader"]
                .as_str()
                .unwrap_or("Unknown Artist")
                .to_string();

            let (artist, clean_title) = if title.contains(" - ") {
                let parts: Vec<&str> = title.splitn(2, " - ").collect();
                (parts[0].trim().to_string(), parts[1].trim().to_string())
            } else {
                (uploader, title)
            };

            let year = item["release_year"]
                .as_i64()
                .map(|y| y as i32)
                .or_else(|| {
                    item["upload_date"]
                        .as_str()
                        .and_then(|d| if d.len() >= 4 { d[0..4].parse::<i32>().ok() } else { None })
                })
                .or_else(|| {
                    item["release_date"]
                        .as_str()
                        .and_then(|d| if d.len() >= 4 { d[0..4].parse::<i32>().ok() } else { None })
                });

            results.push(HarbourSearchResult {
                id: item["id"].as_str().unwrap_or_default().to_string(),
                title: clean_title,
                artist: artist,
                album: "YouTube".to_string(),
                duration: item["duration"].as_f64().unwrap_or(0.0),
                cover_art: if let Some(thumbs) = item["thumbnails"].as_array() {
                    thumbs.last().and_then(|t| t["url"].as_str()).unwrap_or_default().to_string()
                } else {
                    String::new()
                },
                url: item["url"].as_str().unwrap_or_default().to_string(),
                preview_url: None,
                year,
                genre: None,
            });
        }
    }
    Ok(results)
}

#[tauri::command]
async fn fetch_track_metadata(app_handle: tauri::AppHandle, query: String) -> Result<HarbourSearchResult, String> {
    if query.contains("jiosaavn.com") {
        let results = search_jiosaavn(app_handle.clone(), query.clone()).await?;
        if !results.is_empty() {
            return Ok(results[0].clone());
        }
    }
    
    if query.contains("youtube.com") || query.contains("youtu.be") {
        let results = search_youtube_direct(app_handle.clone(), query.clone()).await?;
        if !results.is_empty() {
            return Ok(results[0].clone());
        }
    }

    let results = search_itunes(app_handle, query).await?;
    if !results.is_empty() {
        return Ok(results[0].clone());
    }

    Err("No metadata found for this link".to_string())
}

#[derive(Clone, Serialize)]
struct DownloadProgress {
    id: String,
    progress: f64,
}

#[derive(Clone, Serialize)]
struct DownloadLog {
    id: String,
    message: String,
}

/// Throttled progress emitter - prevents IPC flooding by emitting at most once per 100ms
struct ThrottledEmitter {
    app_handle: tauri::AppHandle,
    download_id: String,
    last_emit: std::sync::Mutex<std::time::Instant>,
}

impl ThrottledEmitter {
    fn new(app_handle: tauri::AppHandle, download_id: String) -> Self {
        Self {
            app_handle,
            download_id,
            last_emit: std::sync::Mutex::new(std::time::Instant::now() - std::time::Duration::from_millis(200)),
        }
    }

    fn emit(&self, progress: f64) {
        let mut last = self.last_emit.lock().unwrap();
        if last.elapsed() >= std::time::Duration::from_millis(100) {
            let _ = self.app_handle.emit("download-progress", DownloadProgress {
                id: self.download_id.clone(),
                progress,
            });
            *last = std::time::Instant::now();
        }
    }
}

fn handle_downloaded_lyrics(lyrics_text: &str, tag: &mut Tag) {
    let clean = clean_lrc_tags(lyrics_text);
    tag.insert_text(ItemKey::Lyrics, clean);
}

async fn containerize_stream(input_path: &Path, output_path: &Path, ffmpeg_path: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    use std::io::{BufRead, BufReader};

    if !ffmpeg_path.exists() {
        return Err("FFmpeg not found for container remux".to_string());
    }

    let input_path = input_path.to_path_buf();
    let output_path = output_path.to_path_buf();
    let ffmpeg_path = ffmpeg_path.to_path_buf();

    // Run FFmpeg in blocking thread to not block tokio runtime
    tokio::task::spawn_blocking(move || {
        let mut cmd = Command::new(&ffmpeg_path);
        cmd.arg("-y") // Overwrite output without asking
            .arg("-i")
            .arg(&input_path)
            .arg("-c:a")
            .arg("copy") // Lossless audio copy to preserve quality
            .arg("-vn") // Don't copy video streams
            .arg("-movflags")
            .arg("+faststart") // Optimize for streaming
            .arg(&output_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }

        let mut child = cmd.spawn().map_err(|e| format!("Failed to spawn FFmpeg: {}", e))?;

        // Drain stderr to detect errors early
        let mut error_lines = Vec::new();
        if let Some(stderr) = child.stderr.take() {
            let reader = BufReader::new(stderr);
            for line in reader.lines().flatten() {
                if line.to_lowercase().contains("error") {
                    error_lines.push(line);
                }
            }
        }

        let exit_status = child.wait()
            .map_err(|e| format!("Failed to wait for FFmpeg: {}", e))?;

        if !exit_status.success() {
            if !error_lines.is_empty() {
                let err = format!("FFmpeg remux failed: {}", error_lines.join("; "));
                eprintln!("[DOWNLOAD ERROR] {}", err);
                return Err(err);
            }
            let err = format!("FFmpeg exited with status: {:?}", exit_status.code());
            eprintln!("[DOWNLOAD ERROR] {}", err);
            return Err(err);
        }

        // Verify output exists and has reasonable size
        if !output_path.exists() || output_path.metadata().map(|m| m.len()).unwrap_or(0) < 1024 {
            return Err("FFmpeg produced invalid output file".to_string());
        }

        Ok(())
    }).await
        .map_err(|e| format!("FFmpeg task join error: {}", e))?
}

async fn validate_and_test_tag_writability(file_path: &Path) -> bool {
    // First, verify the file is readable - this validates container integrity
    if !file_path.exists() {
        return false;
    }

    let Ok(file) = lofty::read_from_path(file_path) else {
        log::debug!("Container validation failed: file not readable by lofty");
        return false;
    };

    // Check if file has a valid tag type that supports metadata
    // In lofty 0.18, TagType::Mp4Ilst is used for MP4/M4A files
    let tag_type = file.primary_tag_type();
    let is_taggable = matches!(
        tag_type,
        lofty::TagType::Mp4Ilst
            | lofty::TagType::Id3v2
            | lofty::TagType::VorbisComments
            | lofty::TagType::Ape
            | lofty::TagType::RiffInfo
    );

    if !is_taggable {
        log::debug!("Container tag type {:?} may not support metadata editing", tag_type);
        return false;
    }

    // For MP4, verify the file has an 'ilst' box inside 'moov' by trying to read tags
    if tag_type == lofty::TagType::Mp4Ilst {
        if file.primary_tag().is_some() {
            // Successfully read tags means ilst box exists and is readable
            log::debug!("MP4 container validation passed: ilst box present and readable");
            true
        } else {
            log::debug!("MP4 container has no primary tag - may lack ilst atom");
            false
        }
    } else {
        // For ID3, Vorbis, APE, WAV - if we can read, we can write
        true
    }
}

fn decrypt_jiosaavn_url(encrypted_b64: &str) -> Result<String, String> {
    use des::cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray};
    use des::Des;

    let cipher = Des::new_from_slice(b"38346591").map_err(|e| format!("DES key error: {}", e))?;
    let mut data = general_purpose::STANDARD
        .decode(encrypted_b64.trim())
        .map_err(|e| format!("Base64 decode error: {}", e))?;

    if data.len() % 8 != 0 {
        return Err("Encrypted data length is not a multiple of 8".to_string());
    }

    for chunk in data.chunks_exact_mut(8) {
        let block = GenericArray::from_mut_slice(chunk);
        cipher.decrypt_block(block);
    }

    if let Some(&pad) = data.last() {
        let pad = pad as usize;
        if pad > 0 && pad <= 8 && data.len() >= pad {
            data.truncate(data.len() - pad);
        }
    }

    let url = String::from_utf8(data).map_err(|e| format!("UTF-8 decode error: {}", e))?;
    let upgraded = url
        .replace("_96.mp4", "_320.mp4")
        .replace("_160.mp4", "_320.mp4")
        .replace("_96.mp3", "_320.mp3")
        .replace("_160.mp3", "_320.mp3");

    Ok(upgraded)
}

#[derive(Debug, Clone)]
struct JioSaavnResolved {
    cdn_url: String,
    title: String,
    artist: String,
    album: String,
    cover_art: String,
    format: String,
    year: Option<i32>,
    genre: Option<String>,
}

async fn resolve_jiosaavn_stream(
    client: &reqwest::Client,
    song_id: Option<&str>,
    title: &str,
    artist: &str,
    _url: Option<&str>,
) -> Result<JioSaavnResolved, String> {
    let mut target_id = song_id.unwrap_or("").trim().to_string();

    // Helper for retry with exponential backoff
    async fn fetch_with_retry<T>(
        client: &reqwest::Client,
        url: &str,
        mut parser: impl FnMut(serde_json::Value) -> Result<T, String>,
        max_retries: u32,
    ) -> Result<T, String> {
        let mut last_err = String::new();
        for attempt in 0..=max_retries {
            let resp = client
                .get(url)
                .header(reqwest::header::USER_AGENT, "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
                .send()
                .await;

            match resp {
                Ok(r) if r.status().is_success() => {
                    let data: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
                    return parser(data);
                }
                Ok(r) => {
                    let status = r.status();
                    last_err = format!("HTTP {}", status);
                    if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                        // Retry on server errors and rate limits
                    } else {
                        return Err(format!("JioSaavn API error: {}", status));
                    }
                }
                Err(e) => {
                    last_err = format!("Network error: {}", e);
                }
            }

            if attempt < max_retries {
                // Exponential backoff: 200ms, 400ms, 800ms...
                let delay = 200 * (1u64 << attempt);
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
        }
        Err(format!("JioSaavn request failed after {} retries: {}", max_retries, last_err))
    }

    if target_id.is_empty() {
        let clean_title = title
            .replace(|c: char| !c.is_alphanumeric() && c != ' ', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let clean_artist = artist
            .replace(|c: char| !c.is_alphanumeric() && c != ' ', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        let query = format!("{} {}", clean_artist, clean_title).trim().to_string();
        let search_url = format!(
            "https://www.jiosaavn.com/api.php?__call=autocomplete.get&_format=json&_marker=0&cc=in&includeMetaTags=1&query={}",
            urlencoding::encode(&query)
        );

        let data: serde_json::Value = fetch_with_retry(
            client,
            &search_url,
            |data| Ok(data),
            2,
        ).await?;

        if let Some(songs) = data["songs"]["data"].as_array() {
            let lower_title = title.to_lowercase();
            let lower_artist = artist.to_lowercase();
            for s in songs {
                let s_title = s["title"].as_str().unwrap_or_default().to_lowercase();
                let s_desc = s["description"].as_str().unwrap_or_default().to_lowercase();
                let s_artists = s["more_info"]["primary_artists"].as_str().unwrap_or_default().to_lowercase();

                let title_match = s_title.contains(&lower_title) || lower_title.contains(&s_title);
                let artist_match = s_desc.contains(&lower_artist) || s_artists.contains(&lower_artist) || lower_artist.contains(&s_artists);

                if title_match && artist_match {
                    target_id = s["id"].as_str().unwrap_or_default().to_string();
                    break;
                }
            }
        }
    }

    if target_id.is_empty() {
        return Err("Could not find JioSaavn song ID".to_string());
    }

    let detail_url = format!(
        "https://www.jiosaavn.com/api.php?__call=song.getDetails&cc=in&_marker=0%3F_marker%3D0&_format=json&pids={}",
        target_id
    );

    let data: serde_json::Value = fetch_with_retry(
        client,
        &detail_url,
        |data| Ok(data),
        2,
    ).await?;
    let song_obj = data.get(&target_id)
        .or_else(|| data.get("songs").and_then(|s| s.as_array()).and_then(|arr| arr.first()))
        .or_else(|| data.as_object().and_then(|m| m.values().next()))
        .ok_or_else(|| "Could not locate song details in JioSaavn response".to_string())?;

    let encrypted = song_obj["encrypted_media_url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "No encrypted_media_url found in JioSaavn details".to_string())?;

    let cdn_url = decrypt_jiosaavn_url(encrypted)?;

    let s_title = song_obj["song"]
        .as_str()
        .unwrap_or(title)
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&#039;", "'");
    let raw_artist = song_obj["primary_artists"]
        .as_str()
        .filter(|a| !a.trim().is_empty())
        .or_else(|| song_obj["singers"].as_str().filter(|a| !a.trim().is_empty()))
        .unwrap_or(artist);
    let s_artist = clean_artist_name(raw_artist);
    let raw_album = song_obj["album"].as_str().unwrap_or("");
    let s_album = clean_artist_name(raw_album);
    let s_cover = song_obj["image"]
        .as_str()
        .unwrap_or("")
        .replace("150x150", "500x500")
        .replace("50x50", "500x500");

    let fmt = if cdn_url.contains(".mp4") || cdn_url.contains(".m4a") {
        "m4a".to_string()
    } else {
        "mp3".to_string()
    };

    let s_year = song_obj["year"]
        .as_i64()
        .map(|y| y as i32)
        .or_else(|| song_obj["year"].as_str().and_then(|y| y.parse::<i32>().ok()));
    let s_genre = song_obj["genre"].as_str().map(|g| clean_artist_name(g));

    Ok(JioSaavnResolved {
        cdn_url,
        title: s_title,
        artist: s_artist,
        album: s_album,
        cover_art: s_cover,
        format: fmt,
        year: s_year,
        genre: s_genre,
    })
}

fn kill_process(pid: u32) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(&["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .output();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = std::process::Command::new("kill")
            .args(&["-9", &pid.to_string()])
            .output();
    }
}

fn cleanup_target_files(target_path: &Path) {
    let _ = fs::remove_file(target_path);
    let part_path = PathBuf::from(format!("{}.part", target_path.display()));
    let _ = fs::remove_file(part_path);
    let ytdl_path = PathBuf::from(format!("{}.ytdl", target_path.display()));
    let _ = fs::remove_file(ytdl_path);
    let download_part_path = PathBuf::from(format!("{}.download.part", target_path.display()));
    let _ = fs::remove_file(download_part_path);

    if let (Some(parent), Some(file_stem)) = (target_path.parent(), target_path.file_stem()) {
        let stem_str = file_stem.to_string_lossy();
        if let Ok(entries) = fs::read_dir(parent) {
            for entry in entries.flatten() {
                let p = entry.path();
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                if name.starts_with(&*stem_str)
                    && (name.ends_with(".part")
                        || name.ends_with(".ytdl")
                        || name.ends_with(".temp")
                        || name.ends_with(".mp4")
                        || name.ends_with(".webm")
                        || name.ends_with(".m4a")
                        || name.ends_with(".download.part"))
                {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }
}

async fn download_jiosaavn_direct(
    app_handle: &tauri::AppHandle,
    client: &reqwest::Client,
    cdn_url: &str,
    target_path: &Path,
    download_id: &str,
    cancelled: Arc<AtomicBool>,
) -> Result<(PathBuf, u64), String> {
    use futures_util::StreamExt;
    use std::io::Write;

    // Retry loop with exponential backoff for network resilience
    let mut last_err = String::new();
    for attempt in 0..=2 {
        let response = client
            .get(cdn_url)
            .header(reqwest::header::USER_AGENT, "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .send()
            .await;

        let response = match response {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                last_err = format!("JioSaavn CDN returned HTTP {}", r.status());
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(500 * (1u64 << attempt))).await;
                    continue;
                }
                eprintln!("[DOWNLOAD ERROR] JioSaavn: {}", last_err);
                return Err(last_err);
            }
            Err(e) => {
                last_err = format!("Failed to connect to JioSaavn CDN: {}", e);
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(500 * (1u64 << attempt))).await;
                    continue;
                }
                eprintln!("[DOWNLOAD ERROR] JioSaavn: {}", last_err);
                return Err(last_err);
            }
        };

        let total_size = response.content_length().unwrap_or(0);
        let _ = app_handle.emit("download-log", DownloadLog {
            id: download_id.to_string(),
            message: format!("Downloading 320kbps audio{}...", if total_size > 0 {
                format!(" ({:.1} MB)", total_size as f64 / 1_048_576.0)
            } else {
                "".to_string()
            }),
        });

        // Create staging file first
        let temp_path = target_path.with_extension("m4a.part");
        let mut file = fs::File::create(&temp_path)
            .map_err(|e| format!("Failed to create staging file: {}", e))?;
        let mut downloaded: u64 = 0;
        let mut stream = response.bytes_stream();

        // Throttled progress emitter
        let emitter = ThrottledEmitter::new(app_handle.clone(), download_id.to_string());

        let mut stream_failed = false;
        while let Some(chunk_res) = stream.next().await {
            if cancelled.load(Ordering::Relaxed) {
                let _ = fs::remove_file(&temp_path);
                return Err("Download cancelled".to_string());
            }
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    last_err = format!("Stream read error: {}", e);
                    stream_failed = true;
                    break;
                }
            };
            if let Err(e) = file.write_all(&chunk) {
                last_err = format!("Disk write error: {}", e);
                stream_failed = true;
                break;
            }
            downloaded += chunk.len() as u64;

            if total_size > 0 {
                let stream_ratio = downloaded as f64 / total_size as f64;
                let progress = 10.0 + (stream_ratio * 55.0);
                emitter.emit(progress.min(65.0));
            }
        }

        if stream_failed {
            let _ = fs::remove_file(&temp_path);
            if attempt < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(500 * (1u64 << attempt))).await;
                continue;
            }
            eprintln!("[DOWNLOAD ERROR] JioSaavn stream: {}", last_err);
            return Err(last_err);
        }

        file.flush().map_err(|e| format!("Disk flush error: {}", e))?;
        drop(file);

        // Verify downloaded size matches Content-Length or contains valid audio
        let actual_size = temp_path.metadata().map(|m| m.len()).unwrap_or(0);
        if total_size > 0 && actual_size != total_size {
            let _ = fs::remove_file(&temp_path);
            last_err = format!("Incomplete download: expected {} bytes, got {}", total_size, actual_size);
            if attempt < 2 {
                tokio::time::sleep(std::time::Duration::from_millis(500 * (1u64 << attempt))).await;
                continue;
            }
            eprintln!("[DOWNLOAD ERROR] JioSaavn size mismatch: {}", last_err);
            return Err(last_err);
        }

        return Ok((temp_path, actual_size));
    }

    Err(last_err)
}

async fn tag_downloaded_file(
    target_path: &Path,
    title: &str,
    artist: &str,
    album: &str,
    cover_art: &str,
    url: Option<&str>,
    provider: Option<&str>,
    genre: Option<&str>,
    year: Option<i32>,
) -> Result<(), String> {
    let clean_artist = clean_artist_name(artist);
    let clean_album = clean_artist_name(album);

    // If year is missing, try a fast lookup via iTunes Search API (3-sec timeout)
    let mut resolved_year = year;
    if resolved_year.is_none() && !title.is_empty() {
        let clean_q = format!("{} {}", clean_artist, title);
        let search_url = format!(
            "https://itunes.apple.com/search?term={}&entity=song&limit=1",
            urlencoding::encode(&clean_q)
        );
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(3))
            .build()
            .unwrap_or_default();
        if let Ok(resp) = client
            .get(&search_url)
            .header(reqwest::header::USER_AGENT, "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .send()
            .await
        {
            if let Ok(data) = resp.json::<serde_json::Value>().await {
                if let Some(first) = data["results"].as_array().and_then(|arr| arr.first()) {
                    if let Some(d) = first["releaseDate"].as_str() {
                        if d.len() >= 4 {
                            resolved_year = d[0..4].parse::<i32>().ok();
                        }
                    }
                }
            }
        }
    }

    if let Ok(mut tagged_file) = lofty::read_from_path(target_path) {
        let tag = match tagged_file.primary_tag_mut() {
            Some(t) => t,
            None => {
                let t_type = tagged_file.primary_tag_type();
                tagged_file.insert_tag(Tag::new(t_type));
                tagged_file.primary_tag_mut().unwrap()
            }
        };

        if !title.is_empty() {
            tag.set_title(title.to_string());
            tag.insert_text(ItemKey::TrackTitle, title.to_string());
        }
        if !clean_artist.is_empty() {
            tag.set_artist(clean_artist.clone());
            tag.insert_text(ItemKey::TrackArtist, clean_artist.clone());
        }
        if !clean_album.is_empty() {
            tag.set_album(clean_album.clone());
            tag.insert_text(ItemKey::AlbumTitle, clean_album);
        }
        if let Some(g) = genre {
            if !g.trim().is_empty() {
                tag.set_genre(g.trim().to_string());
                tag.insert_text(ItemKey::Genre, g.trim().to_string());
            }
        }
        if let Some(y) = resolved_year {
            tag.set_year(y as u32);
            tag.insert_text(ItemKey::Year, y.to_string());
            tag.insert_text(ItemKey::RecordingDate, y.to_string());
        }

        // Save source ID and provider for recommendation feature
        let mut comment = String::new();
        if let Some(sid) = url {
            comment.push_str(&format!("mws-id:{}\n", sid));
        }
        if let Some(p) = provider {
            comment.push_str(&format!("mws-provider:{}", p));
        }
        if !comment.is_empty() {
            tag.insert_text(ItemKey::Comment, comment);
        }

        // Auto fetch and embed lyrics (clean line LRC into audio tag)
        let search_query = format!("{} {}", clean_artist, title);
        if let Ok(Some(lyrics_text)) = fetch_lyrics(search_query).await {
            handle_downloaded_lyrics(&lyrics_text, tag);
        }

        // Attempt to download and embed cover art with strict 6s timeout so it never hangs
        if !cover_art.is_empty() {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(6))
                .build()
                .unwrap_or_default();
            if let Ok(resp) = client.get(cover_art).send().await {
                if let Ok(bytes) = resp.bytes().await {
                    let picture = Picture::new_unchecked(
                        PictureType::CoverFront,
                        Some(MimeType::Jpeg),
                        None,
                        bytes.to_vec(),
                    );
                    tag.push_picture(picture);
                }
            }
        }

        // CRITICAL FIX: Use tokio::task::spawn_blocking for blocking lofty operations
        let target_path_clone = target_path.to_path_buf();
        let save_result = tokio::task::spawn_blocking(move || {
            tagged_file.save_to_path(&target_path_clone).map_err(|e| format!("Lofty save error: {}", e))
        }).await;

        match save_result {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(e),
            Err(e) => return Err(format!("Tagging task join error: {}", e)),
        }
    }
    Ok(())
}

fn sanitize_filename_component(s: &str) -> String {
    let forbidden = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    let cleaned: String = s
        .chars()
        .map(|c| if forbidden.contains(&c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "Unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct YouTubeCandidate {
    id: String,
    title: String,
    uploader: String,
    duration: Option<f64>,
    score: f64,
}

fn score_youtube_candidate(
    cand_title: &str,
    cand_uploader: &str,
    cand_dur: Option<f64>,
    target_title: &str,
    target_artist: &str,
    expected_dur: Option<f64>,
) -> f64 {
    let lower_cand_title = cand_title.to_lowercase();
    let lower_cand_uploader = cand_uploader.to_lowercase();
    let lower_target_title = target_title.to_lowercase();
    let lower_target_artist = target_artist.to_lowercase();

    // Split target artist into tokens (handles collaborations e.g. "Kendrick Lamar, Rihanna" or "Daft Punk ft. Pharrell")
    let artist_tokens: Vec<String> = lower_target_artist
        .split(|c: char| c == ',' || c == '&' || c == '/' || c == ';')
        .flat_map(|part| part.split(" feat. ").flat_map(|p| p.split(" ft. ")))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let primary_artist = artist_tokens.first().cloned().unwrap_or_else(|| lower_target_artist.clone());
    let artist_words: Vec<&str> = primary_artist
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.len() >= 2)
        .collect();

    let title_words: Vec<&str> = lower_target_title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();

    let mut score = 0.0;

    // 1. ARTIST MATCHING (+45 max, -60 penalty)
    let artist_in_uploader = (!lower_target_artist.is_empty() && lower_cand_uploader.contains(&lower_target_artist))
        || artist_tokens.iter().any(|t| !t.is_empty() && lower_cand_uploader.contains(t));
    let artist_in_title = (!lower_target_artist.is_empty() && lower_cand_title.contains(&lower_target_artist))
        || artist_tokens.iter().any(|t| !t.is_empty() && lower_cand_title.contains(t));

    let mut artist_words_found = 0;
    for w in &artist_words {
        if lower_cand_uploader.contains(w) || lower_cand_title.contains(w) {
            artist_words_found += 1;
        }
    }

    if artist_in_uploader {
        score += 45.0;
    } else if artist_in_title {
        score += 35.0;
    } else if !artist_words.is_empty() && artist_words_found == artist_words.len() {
        score += 25.0;
    } else {
        // Critical: if artist is completely missing from both uploader and title, heavily penalize!
        score -= 60.0;
    }

    // 2. TITLE MATCHING (+40 max, -50 penalty)
    let mut title_words_found = 0;
    for w in &title_words {
        if lower_cand_title.contains(w) {
            title_words_found += 1;
        }
    }

    let title_ratio = if !title_words.is_empty() {
        title_words_found as f64 / title_words.len() as f64
    } else {
        0.0
    };

    if title_ratio >= 1.0 {
        score += 40.0;
    } else if title_ratio >= 0.6 {
        score += 20.0;
    } else {
        score -= 50.0;
    }

    // Penalize conflicting prefixes on short titles (e.g. "New Again", "Never Again" when target is "again")
    let bad_prefixes = [
        "new ", "never ", "wonderin' ", "did it ", "i love her ",
        "here comes ", "born ", "not ", "once ", "see you ",
        "back ", "try ", "alive ", "start ", "over "
    ];
    for bp in bad_prefixes {
        if lower_cand_title.contains(bp) && !lower_target_title.contains(bp) {
            score -= 45.0;
        }
    }

    // 3. DURATION MATCHING (+35 max, severe penalties for large mismatches)
    if let (Some(cand_d), Some(exp_d)) = (cand_dur, expected_dur) {
        if exp_d > 10.0 && cand_d > 5.0 {
            let diff = (cand_d - exp_d).abs();
            if diff <= 4.0 {
                score += 35.0; // Near exact match
            } else if diff <= 10.0 {
                score += 25.0;
            } else if diff <= 20.0 {
                score += 12.0;
            } else if diff <= 35.0 {
                score -= 5.0;
            } else if diff <= 60.0 {
                score -= 35.0;
            } else {
                score -= 75.0; // Major duration mismatch (> 1 min)
            }

            // Extreme duration mismatch (e.g. 1-hour loops or 30-min mixes)
            if cand_d > 500.0 && exp_d < 350.0 {
                score -= 100.0;
            }
        }
    }

    // 4. OFFICIAL AUDIO / TOPIC BONUSES
    if lower_cand_uploader.ends_with("- topic") {
        score += 25.0; // Official YouTube Music track
    }
    if (lower_cand_title.contains("official audio") || lower_cand_title.contains("(audio)"))
        && (artist_in_uploader || artist_in_title)
    {
        score += 15.0;
    }
    if lower_cand_title.contains("official video") || lower_cand_title.contains("official music video") {
        score += 10.0;
    }

    // 5. NEGATIVE FLAGS (Unless target explicitly asked for them)
    let junk_patterns = [
        ("slowed", -35.0),
        ("reverb", -35.0),
        ("sped up", -35.0),
        ("nightcore", -40.0),
        ("daycore", -40.0),
        ("8d audio", -30.0),
        ("bass boosted", -25.0),
        ("cover", -45.0),
        ("tribute", -45.0),
        ("instrumental", -40.0),
        ("karaoke", -45.0),
        ("remake", -40.0),
        ("parody", -50.0),
        ("reaction", -60.0),
        ("review", -60.0),
        ("tutorial", -60.0),
        ("how to", -60.0),
        ("1 hour", -60.0),
        ("10 hour", -70.0),
        ("loop", -50.0),
        ("extended", -30.0),
    ];

    for (pattern, penalty) in junk_patterns {
        if lower_cand_title.contains(pattern) && !lower_target_title.contains(pattern) {
            score += penalty;
        }
    }

    score
}

async fn resolve_exact_youtube_stream(
    yt_dlp_path: &Path,
    clean_artist: &str,
    title: &str,
    expected_duration: Option<f64>,
    app_handle: &tauri::AppHandle,
    download_id: &str,
    cancelled: Arc<AtomicBool>,
) -> Result<String, String> {
    use std::process::Command;
    use tauri::Emitter;

    let queries = vec![
        format!("ytsearch12:{} - {}", clean_artist, title),
        format!("ytsearch12:{} - {} Topic", clean_artist, title),
        format!("ytsearch12:{} {}", clean_artist, title),
    ];

    let mut best_candidate: Option<YouTubeCandidate> = None;

    for (q_idx, query) in queries.iter().enumerate() {
        if cancelled.load(Ordering::Relaxed) {
            return Err("Download cancelled".to_string());
        }

        let _ = app_handle.emit("download-log", DownloadLog {
            id: download_id.to_string(),
            message: format!("Searching YouTube candidates (pass {}/{})...", q_idx + 1, queries.len()),
        });

        let mut cmd = if yt_dlp_path.exists() {
            Command::new(yt_dlp_path)
        } else {
            Command::new("yt-dlp")
        };

        cmd.args(&[
            "--flat-playlist",
            "--no-warnings",
            "--no-check-certificates",
            "--print",
            "%(id)s\t%(title)s\t%(uploader)s\t%(duration)s",
            query,
        ]);

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }

        let output = match cmd.output() {
            Ok(o) => o,
            Err(e) => {
                eprintln!("yt-dlp candidate search execution error: {}", e);
                continue;
            }
        };

        if cancelled.load(Ordering::Relaxed) {
            return Err("Download cancelled".to_string());
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 3 {
                continue;
            }
            let id = parts[0].trim().to_string();
            if id.is_empty() || id.len() != 11 {
                continue;
            }
            let cand_title = parts[1].trim().to_string();
            let uploader = parts[2].trim().to_string();
            let dur = parts.get(3).and_then(|d| d.trim().parse::<f64>().ok());

            let score = score_youtube_candidate(
                &cand_title,
                &uploader,
                dur,
                title,
                clean_artist,
                expected_duration,
            );

            if let Some(ref current_best) = best_candidate {
                if score > current_best.score {
                    best_candidate = Some(YouTubeCandidate {
                        id,
                        title: cand_title,
                        uploader,
                        duration: dur,
                        score,
                    });
                }
            } else {
                best_candidate = Some(YouTubeCandidate {
                    id,
                    title: cand_title,
                    uploader,
                    duration: dur,
                    score,
                });
            }
        }

        // If we found a candidate with high confidence (>= 60.0), we can stop querying early!
        if let Some(ref best) = best_candidate {
            if best.score >= 60.0 {
                break;
            }
        }
    }

    if cancelled.load(Ordering::Relaxed) {
        return Err("Download cancelled".to_string());
    }

    if let Some(winner) = best_candidate {
        // Enforce minimum threshold score (>= 20.0) so completely unrelated songs are never picked
        if winner.score >= 20.0 {
            let _ = app_handle.emit("download-log", DownloadLog {
                id: download_id.to_string(),
                message: format!("Verified audio match: \"{}\" ({})", winner.title, winner.uploader),
            });
            return Ok(format!("https://www.youtube.com/watch?v={}", winner.id));
        } else {
            eprintln!(
                "Best candidate rejected due to low confidence: \"{}\" by {} (Score: {:.1})",
                winner.title, winner.uploader, winner.score
            );
        }
    }

    Err(format!(
        "No verified audio match found for \"{} - {}\". Aborted to prevent incorrect track download.",
        clean_artist, title
    ))
}

#[tauri::command]
async fn download_track(
    app_handle: tauri::AppHandle,
    music_dir: String,
    title: String,
    artist: String,
    _album: String,
    _cover_art: String,
    download_id: String,
    url: Option<String>,
    format: Option<String>,
    ip_version: Option<String>,
    provider: Option<String>,
    track_id: Option<String>,
    genre: Option<String>,
    year: Option<i32>,
    duration: Option<f64>,
) -> Result<String, String> {
    use std::process::{Command, Stdio};
    use std::io::{BufRead, BufReader};
    use tauri::Emitter;

    let download_handle = ActiveDownloadHandle {
        cancelled: Arc::new(AtomicBool::new(false)),
        pid: Arc::new(Mutex::new(None)),
        target_path: Arc::new(Mutex::new(None)),
    };

    if let Some(state) = app_handle.try_state::<AppState>() {
        if let Ok(mut map) = state.active_downloads.lock() {
            map.insert(download_id.clone(), download_handle.clone());
        }
    }

    let _guard = ActiveDownloadGuard {
        app_handle: app_handle.clone(),
        download_id: download_id.clone(),
    };

    // Limit concurrent downloads to prevent resource exhaustion
    let semaphore_arc: Option<Arc<tokio::sync::Semaphore>> = app_handle.try_state::<AppState>()
        .map(|state| state.download_semaphore.clone());

    // Acquire owned permit that holds the Arc internally, avoiding reference lifetime issues
    let _permit = if let Some(sem) = semaphore_arc {
        sem.acquire_owned().await.ok()
    } else {
        None
    };

    // --- High-Speed JioSaavn Direct Download (320kbps CDN) ---
    let is_jiosaavn = provider.as_deref() == Some("jiosaavn")
        || url.as_deref().unwrap_or_default().contains("jiosaavn.com")
        || url.as_deref().unwrap_or_default().contains("saavncdn.com");

    if is_jiosaavn {
        if download_handle.cancelled.load(Ordering::Relaxed) {
            return Err("Download cancelled".to_string());
        }

        let _ = app_handle.emit("download-progress", DownloadProgress {
            id: download_id.clone(),
            progress: 5.0,
        });
        let _ = app_handle.emit("download-log", DownloadLog {
            id: download_id.clone(),
            message: "Resolving 320kbps stream from JioSaavn CDN...".to_string(),
        });

        let client = get_shared_http_client(&app_handle);

        match resolve_jiosaavn_stream(&client, track_id.as_deref(), &title, &artist, url.as_deref()).await {
            Ok(jio) => {
                if download_handle.cancelled.load(Ordering::Relaxed) {
                    return Err("Download cancelled".to_string());
                }

                let final_title = if title.is_empty() { jio.title } else { title.clone() };
                let clean_input_artist = clean_artist_name(&artist);
                let final_artist = if !jio.artist.is_empty() {
                    jio.artist
                } else if !clean_input_artist.is_empty() {
                    clean_input_artist
                } else {
                    artist.clone()
                };

                let clean_input_album = clean_artist_name(&_album);
                let final_album = if !jio.album.is_empty() {
                    jio.album
                } else if !clean_input_album.is_empty() && clean_input_album != "YouTube" {
                    clean_input_album
                } else {
                    _album.clone()
                };

                let final_cover = if _cover_art.is_empty() { jio.cover_art } else { _cover_art.clone() };

                let safe_title = sanitize_filename_component(&final_title);
                let safe_artist = sanitize_filename_component(&final_artist);
                let ext = jio.format;
                let filename = format!("{} - {}.{}", safe_artist, safe_title, ext);
                let target_path = PathBuf::from(&music_dir).join(&filename);

                if let Ok(mut tp) = download_handle.target_path.lock() {
                    *tp = Some(target_path.clone());
                }

                if download_handle.cancelled.load(Ordering::Relaxed) {
                    cleanup_target_files(&target_path);
                    return Err("Download cancelled".to_string());
                }

                if target_path.exists() {
                    let _ = app_handle.emit("download-progress", DownloadProgress {
                        id: download_id.clone(),
                        progress: 100.0,
                    });
                    return Ok(target_path.to_string_lossy().to_string());
                }

                // Stream audio bytes directly from CDN (maps 10% -> 65%)
                let (temp_path, _temp_size) = tokio::time::timeout(
                    std::time::Duration::from_secs(600),
                    download_jiosaavn_direct(&app_handle, &client, &jio.cdn_url, &target_path, &download_id, download_handle.cancelled.clone())
                ).await
                    .map_err(|_| "JioSaavn download timed out after 10 minutes".to_string())??;

                if download_handle.cancelled.load(Ordering::Relaxed) {
                    let _ = fs::remove_file(&temp_path);
                    cleanup_target_files(&target_path);
                    return Err("Download cancelled".to_string());
                }

                let _ = app_handle.emit("download-progress", DownloadProgress {
                    id: download_id.clone(),
                    progress: 70.0,
                });
                let _ = app_handle.emit("download-log", DownloadLog {
                    id: download_id.clone(),
                    message: "Normalizing container format...".to_string(),
                });

                // Get FFmpeg path for container remux
                let ffmpeg_path = get_ffmpeg_path(&app_handle).await;

                // CRITICAL FIX: Convert raw AAC/MP3 to proper MP4/M4A container with metadata atoms
                // JioSaavn streams are frequently raw ADTS AAC or fragmented MP4 without ilst/udta atoms
                // which makes them uneditable in Windows Explorer, iTunes, and many taggers
                let containerize_future = containerize_stream(&temp_path, &target_path, &ffmpeg_path);
                let remux_result = tokio::time::timeout(
                    std::time::Duration::from_secs(120),
                    containerize_future
                ).await;

                let normalized_path = if remux_result.is_err() || remux_result.unwrap().is_err() {
                    // If remux fails or times out, move temp file directly (it's still playable)
                    log::warn!("Container remux failed or timed out, using raw stream. Tags may not be editable.");
                    let _ = fs::rename(&temp_path, &target_path);
                    target_path.clone()
                } else {
                    // Remux succeeded, use the normalized MP4 file
                    let _ = fs::remove_file(&temp_path);
                    target_path.clone()
                };

                if download_handle.cancelled.load(Ordering::Relaxed) {
                    let _ = fs::remove_file(&normalized_path);
                    cleanup_target_files(&target_path);
                    return Err("Download cancelled".to_string());
                }

                let _ = app_handle.emit("download-progress", DownloadProgress {
                    id: download_id.clone(),
                    progress: 75.0,
                });
                let _ = app_handle.emit("download-log", DownloadLog {
                    id: download_id.clone(),
                    message: "Verifying container integrity with lofty...".to_string(),
                });

                // CRITICAL FIX: Validate metadata writability before committing to library
                if !validate_and_test_tag_writability(&normalized_path).await {
                    log::warn!("Tag validation failed for {}. File may have locked metadata.", normalized_path.display());
                }

                let _ = app_handle.emit("download-progress", DownloadProgress {
                    id: download_id.clone(),
                    progress: 88.0,
                });
                let _ = app_handle.emit("download-log", DownloadLog {
                    id: download_id.clone(),
                    message: "Embedding tags, cover art, and lyrics...".to_string(),
                });

                let final_genre = if genre.is_some() { genre.clone() } else { jio.genre };
                let final_year = if year.is_some() { year } else { jio.year };

                // Embed metadata, cover art, and lyrics (with timeout to prevent hangs)
                let tag_future = tag_downloaded_file(
                    &normalized_path,
                    &final_title,
                    &final_artist,
                    &final_album,
                    &final_cover,
                    url.as_deref(),
                    provider.as_deref(),
                    final_genre.as_deref(),
                    final_year,
                );
                let tag_result = tokio::time::timeout(
                    std::time::Duration::from_secs(30),
                    tag_future
                ).await
                    .map_err(|_| "Tagging timed out after 30 seconds".to_string())
                    .and_then(|r| r);

                // CRITICAL FIX: If tagging failed, keep the file but surface explicit error
                if let Err(e) = tag_result {
                    log::error!("Failed to tag {} after remux: {}", normalized_path.display(), e);
                    // Don't return error - keep the file, just note the issue
                    let _ = app_handle.emit("download-log", DownloadLog {
                        id: download_id.clone(),
                        message: format!("Warning: Post-remux tagging failed: {}", e),
                    });
                }

                if download_handle.cancelled.load(Ordering::Relaxed) {
                    let _ = fs::remove_file(&normalized_path);
                    cleanup_target_files(&target_path);
                    return Err("Download cancelled".to_string());
                }

                let _ = app_handle.emit("download-progress", DownloadProgress {
                    id: download_id.clone(),
                    progress: 100.0,
                });
                let _ = app_handle.emit("download-log", DownloadLog {
                    id: download_id.clone(),
                    message: "Download complete (320kbps JioSaavn CDN)".to_string(),
                });

                return Ok(normalized_path.to_string_lossy().to_string());
            }
            Err(e) => {
                if download_handle.cancelled.load(Ordering::Relaxed) {
                    return Err("Download cancelled".to_string());
                }
                let _ = app_handle.emit("download-log", DownloadLog {
                    id: download_id.clone(),
                    message: format!("JioSaavn direct download failed ({}), falling back to extractor...", e),
                });
            }
        }
    }

    // --- Fast Fallback / Other Providers via Optimized yt-dlp ---
    if download_handle.cancelled.load(Ordering::Relaxed) {
        return Err("Download cancelled".to_string());
    }

    let fmt = format.unwrap_or_else(|| "mp3".to_string());
    let is_video = fmt == "mp4";
    let ipv = if ip_version.unwrap_or_default() == "ipv6" { "-6" } else { "-4" };

    let clean_artist = clean_artist_name(&artist);
    let search_artist = if clean_artist.is_empty() { artist.clone() } else { clean_artist.clone() };
    let safe_title = sanitize_filename_component(&title);
    let safe_artist = sanitize_filename_component(&clean_artist);
    let ext = if is_video { "mp4" } else { "mp3" };
    let filename = format!("{} - {}.{}", safe_artist, safe_title, ext);
    let target_path = PathBuf::from(&music_dir).join(&filename);

    if let Ok(mut tp) = download_handle.target_path.lock() {
        *tp = Some(target_path.clone());
    }

    if download_handle.cancelled.load(Ordering::Relaxed) {
        cleanup_target_files(&target_path);
        return Err("Download cancelled".to_string());
    }

    if target_path.exists() {
        let _ = app_handle.emit("download-progress", DownloadProgress {
            id: download_id.clone(),
            progress: 100.0,
        });
        return Ok(target_path.to_string_lossy().to_string());
    }

    let _ = app_handle.emit("download-progress", DownloadProgress {
        id: download_id.clone(),
        progress: 6.0,
    });
    let _ = app_handle.emit("download-log", DownloadLog {
        id: download_id.clone(),
        message: format!("Searching audio source for \"{} - {}\"...", search_artist, title),
    });

    let yt_dlp_path = get_yt_dlp_path(&app_handle).await;
    let ffmpeg_path = get_ffmpeg_path(&app_handle).await;

    // Determine query: If URL is already a direct YouTube / SoundCloud stream link, use it directly.
    // Otherwise, perform intelligent multi-candidate scoring and duration verification!
    let stream_url = if let Some(ref u) = url {
        if u.contains("youtube.com") || u.contains("youtu.be") || u.contains("soundcloud.com") {
            u.clone()
        } else {
            resolve_exact_youtube_stream(
                &yt_dlp_path,
                &search_artist,
                &title,
                duration,
                &app_handle,
                &download_id,
                download_handle.cancelled.clone(),
            ).await?
        }
    } else {
        resolve_exact_youtube_stream(
            &yt_dlp_path,
            &search_artist,
            &title,
            duration,
            &app_handle,
            &download_id,
            download_handle.cancelled.clone(),
        ).await?
    };

    if download_handle.cancelled.load(Ordering::Relaxed) {
        cleanup_target_files(&target_path);
        return Err("Download cancelled".to_string());
    }

    // CRITICAL FIX: Staging path for yt-dlp to avoid partial files in music dir
    let temp_target = target_path.with_extension("download.part");

    let mut args = vec![
        ipv.to_string(),
        "--no-cache-dir".to_string(),
        "--no-check-certificates".to_string(),
        "--geo-bypass".to_string(),
        "--extractor-args".to_string(), "youtube:player-client=android,web".to_string(),
        "--concurrent-fragments".to_string(), "8".to_string(),
        "--buffer-size".to_string(), "16M".to_string(),
        "--http-chunk-size".to_string(), "10M".to_string(),
        "--no-playlist".to_string(),
        "--no-part".to_string(),
        "--prefer-ffmpeg".to_string(),
        "--newline".to_string(),
        "--progress".to_string(),
    ];

    if is_video {
        args.push("--format".to_string());
        args.push("bestvideo+bestaudio/best".to_string());
        args.push("--merge-output-format".to_string());
        args.push("mp4".to_string());
        args.push("--remux-video".to_string());
        args.push("mp4".to_string());
    } else {
        // High quality YouTube audio extraction with robust format selector
        // Compatible with older yt-dlp versions: tries m4a/webm/opus explicitly, falls back to ba/b
        args.push("--format".to_string());
        args.push("bestaudio[ext=m4a]/bestaudio[ext=webm]/bestaudio[ext=opus]/bestaudio/best".to_string());
        args.push("--extract-audio".to_string());
        args.push("--audio-format".to_string());
        args.push("mp3".to_string());
        args.push("--audio-quality".to_string());
        args.push("0".to_string());
        args.push("--postprocessor-args".to_string());
        args.push("ExtractAudio:-threads 0 -b:a 320k".to_string());
    }

    args.push("--output".to_string());
    args.push(temp_target.to_str().ok_or("Invalid temp target path")?.to_string());

    if ffmpeg_path.exists() {
        args.push("--ffmpeg-location".to_string());
        args.push(ffmpeg_path.to_str().unwrap().to_string());
    }

    args.push(stream_url);

    let mut cmd = if yt_dlp_path.exists() {
        Command::new(&yt_dlp_path)
    } else {
        Command::new("yt-dlp")
    };
    cmd.args(&args);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }

    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let _ = app_handle.emit("download-progress", DownloadProgress {
        id: download_id.clone(),
        progress: 12.0,
    });

    let mut child = cmd.spawn().map_err(|e| format!("Failed to spawn download process: {}", e))?;
    let child_pid = child.id();
    if let Ok(mut pid_guard) = download_handle.pid.lock() {
        *pid_guard = Some(child_pid);
    }

    if download_handle.cancelled.load(Ordering::Relaxed) {
        kill_process(child_pid);
        let _ = fs::remove_file(&temp_target);
        cleanup_target_files(&target_path);
        return Err("Download cancelled".to_string());
    }

    let stdout = child.stdout.take().ok_or("Failed to capture stdout")?;
    let stderr = child.stderr.take().ok_or("Failed to capture stderr")?;

    // Drain stderr concurrently to avoid OS pipe deadlock and capture error details
    let app_handle_err = app_handle.clone();
    let download_id_err = download_id.clone();
    let err_thread = std::thread::spawn(move || {
        let mut err_lines = Vec::new();
        let reader = BufReader::new(stderr);
        for line in reader.lines().flatten() {
            if !line.trim().is_empty() {
                let _ = app_handle_err.emit("download-log", DownloadLog {
                    id: download_id_err.clone(),
                    message: line.clone(),
                });
                err_lines.push(line);
            }
        }
        err_lines.join("\n")
    });

    let mut current_progress = 12.0;
    let reader = BufReader::new(stdout);
    // Throttled progress emitter to prevent IPC flooding
    let emitter = ThrottledEmitter::new(app_handle.clone(), download_id.clone());

    for line in reader.lines().flatten() {
        if download_handle.cancelled.load(Ordering::Relaxed) {
            kill_process(child_pid);
            let _ = fs::remove_file(&temp_target);
            cleanup_target_files(&target_path);
            let _ = err_thread.join();
            return Err("Download cancelled".to_string());
        }

        let _ = app_handle.emit("download-log", DownloadLog {
            id: download_id.clone(),
            message: line.clone(),
        });

        if (line.contains("[youtube]") || line.contains("[info]")) && current_progress < 20.0 {
            current_progress = 20.0;
            emitter.emit(current_progress);
        } else if line.contains("[download]") && line.contains('%') {
            // Parse percentage like "  10.5%"
            let parts: Vec<&str> = line.split_whitespace().collect();
            for p in parts {
                if p.contains('%') {
                    if let Ok(val) = p.replace('%', "").parse::<f64>() {
                        // Map yt-dlp's 0%..100% to 20.0%..80.0%
                        let mapped = 20.0 + (val.clamp(0.0, 100.0) / 100.0) * 60.0;
                        if mapped > current_progress {
                            current_progress = mapped;
                            emitter.emit(current_progress);
                        }
                    }
                }
            }
        } else if (line.contains("[ExtractAudio]") || line.contains("[ffmpeg]")) && current_progress < 84.0 {
            current_progress = 84.0;
            emitter.emit(current_progress);
        }
    }

    // Add timeout to prevent stuck downloads (10 minute max)
    let wait_future = async {
        let status = child.wait().map_err(|e| format!("Failed to wait for download process: {}", e))?;
        let stderr_output = err_thread.join().unwrap_or_default();
        Ok::<(std::process::ExitStatus, String), String>((status, stderr_output))
    };

    let (status, stderr_output) = tokio::time::timeout(
        std::time::Duration::from_secs(600),
        wait_future
    ).await
        .map_err(|_| "Download timed out after 10 minutes".to_string())??;

    if download_handle.cancelled.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&temp_target);
        cleanup_target_files(&target_path);
        return Err("Download cancelled".to_string());
    }

    if !status.success() {
        let _ = fs::remove_file(&temp_target);
        if download_handle.cancelled.load(Ordering::Relaxed) {
            cleanup_target_files(&target_path);
            return Err("Download cancelled".to_string());
        }

        let err_detail = if !stderr_output.is_empty() {
            let error_lines: Vec<&str> = stderr_output
                .lines()
                .filter(|l| l.contains("ERROR:") || l.contains("error:") || l.contains("Error"))
                .collect();
            if !error_lines.is_empty() {
                error_lines.join("; ")
            } else {
                stderr_output.lines().rev().take(3).collect::<Vec<_>>().join("; ")
            }
        } else {
            "Download process exited with error".to_string()
        };
        eprintln!("[DOWNLOAD ERROR] yt-dlp failed: {}", err_detail);
        return Err(format!("Download failed: {}", err_detail));
    }

    if download_handle.cancelled.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&temp_target);
        cleanup_target_files(&target_path);
        return Err("Download cancelled".to_string());
    }

    // Atomic move from temp to final
    if let Err(e) = fs::rename(&temp_target, &target_path) {
        log::error!("Failed to rename temp file: {}", e);
        if let Err(copy_err) = fs::copy(&temp_target, &target_path) {
            return Err(format!("Final file move failed: {}", copy_err));
        }
        let _ = fs::remove_file(&temp_target);
    }

    // --- Automatic Metadata Tagging ---
    let _ = app_handle.emit("download-progress", DownloadProgress {
        id: download_id.clone(),
        progress: 88.0,
    });
    let _ = app_handle.emit("download-log", DownloadLog {
        id: download_id.clone(),
        message: "Applying metadata, cover art and lyrics...".to_string(),
    });

    // Add timeout to prevent tagging hangs
    let tag_future = tag_downloaded_file(
        &target_path,
        &title,
        &artist,
        &_album,
        &_cover_art,
        url.as_deref(),
        provider.as_deref(),
        genre.as_deref(),
        year,
    );
    let tag_result = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        tag_future
    ).await
        .map_err(|_| "Tagging timed out after 30 seconds".to_string())
        .and_then(|r| r);

    if let Err(e) = tag_result {
        log::error!("Metadata tagging failed for {}: {}", target_path.display(), e);
        let _ = app_handle.emit("download-log", DownloadLog {
            id: download_id.clone(),
            message: format!("Warning: Tagging failed: {}", e),
        });
    }

    if download_handle.cancelled.load(Ordering::Relaxed) {
        cleanup_target_files(&target_path);
        return Err("Download cancelled".to_string());
    }

    let _ = app_handle.emit("download-progress", DownloadProgress {
        id: download_id.clone(),
        progress: 100.0,
    });
    let _ = app_handle.emit("download-log", DownloadLog {
        id: download_id.clone(),
        message: "Download complete".to_string(),
    });

    Ok(target_path.to_string_lossy().to_string())
}

#[tauri::command]
async fn cancel_download(
    app_handle: tauri::AppHandle,
    download_id: String,
) -> Result<(), String> {
    if let Some(state) = app_handle.try_state::<AppState>() {
        let handle_opt = {
            if let Ok(mut map) = state.active_downloads.lock() {
                map.remove(&download_id)
            } else {
                None
            }
        };

        if let Some(handle) = handle_opt {
            handle.cancelled.store(true, Ordering::SeqCst);

            if let Ok(pid_opt) = handle.pid.lock() {
                if let Some(pid) = *pid_opt {
                    kill_process(pid);
                }
            }

            if let Ok(tp_opt) = handle.target_path.lock() {
                if let Some(ref path) = *tp_opt {
                    cleanup_target_files(path);
                }
            }
        }
    }

    let _ = app_handle.emit("download-log", DownloadLog {
        id: download_id,
        message: "Download cancelled by user".to_string(),
    });

    Ok(())
}

#[tauri::command]
async fn get_stream_url(app_handle: tauri::AppHandle, url: String) -> Result<String, String> {
    use std::process::Command;
    
    if url.ends_with(".mp3") || url.ends_with(".wav") || url.ends_with(".ogg") || url.ends_with(".flac") || url.ends_with(".m4a") {
        return Ok(url);
    }

    let yt_dlp_path = get_yt_dlp_path(&app_handle).await;
    
    let mut cmd = if yt_dlp_path.exists() {
        Command::new(&yt_dlp_path)
    } else {
        Command::new("yt-dlp")
    };
    
    cmd.args([
        "-g",
        "-f", "bestaudio[ext=m4a]/bestaudio[ext=webm]/bestaudio[ext=opus]/bestaudio/best[acodec!=none]/best",
        "--no-check-certificates",
        "--geo-bypass",
        "--extractor-args", "youtube:player-client=ios,android,web",
        &url
    ]);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }

    let output = cmd.output().map_err(|e| format!("Failed to run yt-dlp: {}", e))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("yt-dlp error: {}", err));
    }

    let stream_url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if stream_url.is_empty() {
        return Err("No stream URL returned".to_string());
    }
    
    Ok(stream_url)
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct ResolvedStream {
    url: String,
    title: String,
    artist: String,
    duration: f64,
    cover_art: String,
}

#[tauri::command]
async fn resolve_stream_metadata(app_handle: tauri::AppHandle, url: String) -> Result<ResolvedStream, String> {
    use std::process::Command;
    
    // Check if it's already a direct audio file stream
    if url.ends_with(".mp3") || url.ends_with(".wav") || url.ends_with(".ogg") || url.ends_with(".flac") || url.ends_with(".m4a") {
        let filename = Path::new(&url)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Web Stream");
        let title = filename.split('.').next().unwrap_or("Web Stream").to_string();
        
        return Ok(ResolvedStream {
            url: url.clone(),
            title,
            artist: "Web Stream".to_string(),
            duration: 0.0,
            cover_art: "".to_string(),
        });
    }

    let yt_dlp_path = get_yt_dlp_path(&app_handle).await;
    
    let mut cmd = if yt_dlp_path.exists() {
        Command::new(&yt_dlp_path)
    } else {
        Command::new("yt-dlp")
    };
    
    cmd.args([
        "--dump-json",
        "--no-playlist",
        "-f", "bestaudio[ext=m4a]/bestaudio[ext=webm]/bestaudio[ext=opus]/bestaudio/best[acodec!=none]/best",
        "--no-check-certificates",
        "--geo-bypass",
        "--extractor-args", "youtube:player-client=ios,android,web",
        &url
    ]);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }

    let output = cmd.output().map_err(|e| format!("Failed to run yt-dlp: {}", e))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("yt-dlp error: {}", err));
    }

    let json_str = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&json_str)
        .map_err(|e| format!("Failed to parse metadata JSON: {}", e))?;

    let stream_url = parsed["url"].as_str().unwrap_or_default().to_string();
    if stream_url.is_empty() {
        return Err("No streaming URL found in metadata".to_string());
    }

    let title = parsed["title"].as_str().unwrap_or("Unknown Title").to_string();
    let artist = parsed["uploader"].as_str().unwrap_or("Unknown Artist").to_string();
    let duration = parsed["duration"].as_f64().unwrap_or(0.0);
    
    let cover_art = parsed["thumbnail"].as_str()
        .or_else(|| parsed["thumbnails"].as_array().and_then(|arr| arr.last()).and_then(|t| t["url"].as_str()))
        .unwrap_or_default()
        .to_string();

    Ok(ResolvedStream {
        url: stream_url,
        title,
        artist,
        duration,
        cover_art,
    })
}


#[tauri::command]
async fn pick_directory(app_handle: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let folder = app_handle.dialog().file().blocking_pick_folder();

    Ok(folder.map(|p| p.to_string()))
}

fn get_cover_art_bytes(final_path: &Path, requested_size: u32, is_lowend: bool) -> Option<Vec<u8>> {
    let path_hash = hash_string(&final_path.to_string_lossy());
    let mem_cache_key = format!("{:x}_{}", path_hash, requested_size);

    // 1. Check in-memory RAM cache first (<0.1ms latency)
    if let Ok(lock) = COVER_MEM_CACHE.lock() {
        if let Some(ref map) = *lock {
            if let Some(data) = map.get(&mem_cache_key) {
                return Some(data.clone());
            }
        }
    }

    // 2. Check disk cache
    let cache_key = format!("{:x}_{}.jpg", path_hash, requested_size);
    let mut cached_path = None;
    if let Ok(lock) = COVERS_CACHE_DIR.lock() {
        if let Some(dir) = &*lock {
            cached_path = Some(dir.join(&cache_key));
        }
    }

    if let Some(ref cp) = cached_path {
        if cp.exists() {
            if let Ok(data) = fs::read(cp) {
                if let Ok(mut lock) = COVER_MEM_CACHE.lock() {
                    let map = lock.get_or_insert_with(std::collections::HashMap::new);
                    if map.len() > 200 {
                        map.clear();
                    }
                    map.insert(mem_cache_key.clone(), data.clone());
                }
                return Some(data);
            }
        }
    }

    // 3. Extract and compress
    let mut raw_data: Option<Vec<u8>> = None;
    if let Ok(tagged) = lofty::read_from_path(final_path) {
        for tag in tagged.tags() {
            if let Some(pic) = tag.pictures().first() {
                raw_data = Some(pic.data().to_vec());
                break;
            }
        }
    }

    // Fallback: check co-located cover image in the same directory
    if raw_data.is_none() {
        if let Some(parent) = final_path.parent() {
            let stem = final_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let candidates = [
                parent.join(format!("{}.jpg", stem)),
                parent.join(format!("{}.png", stem)),
                parent.join("cover.jpg"),
                parent.join("cover.png"),
                parent.join("folder.jpg"),
                parent.join("folder.png"),
                parent.join("front.jpg"),
                parent.join("front.png"),
                parent.join("AlbumArtSmall.jpg"),
            ];
            for cand in &candidates {
                if cand.is_file() {
                    if let Ok(data) = fs::read(cand) {
                        raw_data = Some(data);
                        break;
                    }
                }
            }
        }
    }

    if let Some(raw) = raw_data {
        if let Ok(reader) = ImageReader::new(Cursor::new(&raw)).with_guessed_format() {
            if let Ok(img) = reader.decode() {
                let resized = img.thumbnail(requested_size, requested_size);
                let mut buffer = Cursor::new(Vec::new());
                let quality = if is_lowend { 50 } else { 65 };
                let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, quality);
                if encoder.encode_image(&resized.to_rgb8()).is_ok() {
                    let compressed_data = buffer.into_inner();

                    // Cache to disk
                    if let Some(ref cp) = cached_path {
                        let _ = fs::write(cp, &compressed_data);
                    }

                    // Cache to memory
                    if let Ok(mut lock) = COVER_MEM_CACHE.lock() {
                        let map = lock.get_or_insert_with(std::collections::HashMap::new);
                        if map.len() > 200 {
                            map.clear();
                        }
                        map.insert(mem_cache_key, compressed_data.clone());
                    }

                    return Some(compressed_data);
                }
            }
        }
    }

    None
}

#[tauri::command]
async fn get_cover_art(
    file_path: String,
    size: Option<u32>,
    low_end: Option<bool>,
) -> Result<Option<String>, String> {
    if file_path.starts_with("http://") || file_path.starts_with("https://") || file_path.starts_with("data:") {
        return Ok(Some(file_path));
    }
    let path = Path::new(&file_path);
    if !path.exists() {
        return Ok(None);
    }
    let req_size = size.unwrap_or(256);
    let is_low = low_end.unwrap_or(false);
    if let Some(bytes) = get_cover_art_bytes(path, req_size, is_low) {
        let b64 = general_purpose::STANDARD.encode(bytes);
        Ok(Some(format!("data:image/jpeg;base64,{}", b64)))
    } else {
        Ok(None)
    }
}

#[derive(Debug, Deserialize)]
pub struct TrackMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub year: Option<u32>,
    pub track_number: Option<u32>,
    pub cover_art: Option<String>,
    pub lyrics: Option<String>,
}

#[tauri::command]
async fn save_track_metadata(file_path: String, metadata: TrackMetadata) -> Result<(), String> {
    let path = Path::new(&file_path);
    if !path.exists() {
        return Err(format!("File not found: {}", file_path));
    }

    let mut fetched_cover = None;
    if let Some(ref cover) = metadata.cover_art {
        if cover.starts_with("http") {
            if let Ok(resp) = reqwest::get(cover).await {
                if let Ok(bytes) = resp.bytes().await {
                    fetched_cover = Some(bytes.to_vec());
                }
            }
        } else if cover.starts_with("data:") {
            let parts: Vec<&str> = cover.splitn(2, ',').collect();
            if parts.len() == 2 {
                if let Ok(data) = general_purpose::STANDARD.decode(parts[1]) {
                    fetched_cover = Some(data);
                }
            }
        }
    }

    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("lofty error: {}", e))?;

    let tag = match tagged.primary_tag_mut() {
        Some(t) => t,
        None => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            let tag_type = match ext.as_str() {
                "mp3" => TagType::Id3v2,
                "flac" => TagType::VorbisComments,
                "ogg" | "opus" => TagType::VorbisComments,
                "m4a" | "aac" => TagType::Mp4Ilst,
                "wav" => TagType::RiffInfo,
                "aiff" | "aif" => TagType::Id3v2,
                "wma" => TagType::Ape,
                _ => TagType::Id3v2,
            };
            let new_tag = Tag::new(tag_type);
            tagged.insert_tag(new_tag);
            tagged.primary_tag_mut().unwrap()
        }
    };

    if let Some(title) = metadata.title {
        if !title.is_empty() {
            tag.set_title(title);
        }
    }
    if let Some(artist) = metadata.artist {
        if !artist.is_empty() {
            tag.set_artist(artist);
        }
    }
    if let Some(album) = metadata.album {
        if !album.is_empty() {
            tag.set_album(album);
        }
    }
    if let Some(album_artist) = metadata.album_artist {
        if !album_artist.is_empty() {
            tag.insert_text(ItemKey::AlbumArtist, album_artist);
        }
    }
    if let Some(genre) = metadata.genre {
        if !genre.is_empty() {
            tag.set_genre(genre);
        }
    }
    if let Some(year) = metadata.year {
        tag.set_year(year);
    }
    if let Some(track_number) = metadata.track_number {
        tag.set_track(track_number);
    }
    if let Some(lyrics) = metadata.lyrics {
        if !lyrics.is_empty() {
            let clean = clean_lrc_tags(&lyrics);
            tag.insert_text(ItemKey::Lyrics, clean);
        }
    }

    if let Some(data) = fetched_cover {
        let pic = Picture::new_unchecked(
            PictureType::CoverFront,
            Some(MimeType::Jpeg),
            None,
            data,
        );
        tag.remove_picture_type(PictureType::CoverFront);
        let pics = tag.pictures().to_vec();
        let mut new_pics: Vec<Picture> = pics
            .into_iter()
            .filter(|p| p.pic_type() != PictureType::CoverFront)
            .collect();
        new_pics.push(pic);
        for (i, p) in new_pics.iter().enumerate() {
            tag.set_picture(i, p.clone());
        }
    }

    tagged
        .save_to_path(path)
        .map_err(|e| format!("Failed to save metadata: {}", e))
}

#[tauri::command]
fn set_tray_enabled(
    state: tauri::State<AppState>,
    app: tauri::AppHandle,
    enabled: bool,
) -> Result<(), String> {
    let prev = state.tray_enabled.swap(enabled, Ordering::SeqCst);
    if prev == enabled {
        return Ok(());
    }
    if let Some(tray) = app.tray_by_id("main_tray") {
        let _ = tray.set_visible(enabled);
    }
    Ok(())
}

#[tauri::command]
fn set_dev_mode(
    state: tauri::State<AppState>,
    enabled: bool,
) -> Result<(), String> {
    state.dev_mode_enabled.store(enabled, Ordering::Relaxed);
    Ok(())
}

#[tauri::command]
fn toggle_fullscreen(window: tauri::Window) -> Result<bool, String> {
    let is_fullscreen = window.is_fullscreen().unwrap_or(false);
    let new_state = !is_fullscreen;
    window
        .set_fullscreen(new_state)
        .map_err(|e| e.to_string())?;

    let _ = window.emit("fullscreen-changed", new_state);

    let win_clone = window.clone();
    std::thread::spawn(move || {
        for delay in [50, 150, 300] {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            let real_state = win_clone.is_fullscreen().unwrap_or(new_state);
            let _ = win_clone.emit("fullscreen-changed", real_state);
        }
    });

    Ok(new_state)
}

#[tauri::command]
async fn update_discord_rpc(
    state: tauri::State<'_, DiscordState>,
    title: String,
    artist: String,
    is_playing: bool,
    current_time: f64,
    duration: f64,
    playlist_name: String,
    cover_url: Option<String>,
) -> Result<(), String> {
    if let Ok(tx) = state.tx.lock() {
        let _ = tx.send(DiscordCommand::Update {
            title,
            artist,
            is_playing,
            current_time,
            duration,
            playlist_name,
            cover_url,
        });
    }
    Ok(())
}

#[tauri::command]
async fn clear_discord_rpc(state: tauri::State<'_, DiscordState>) -> Result<(), String> {
    if let Ok(tx) = state.tx.lock() {
        let _ = tx.send(DiscordCommand::Clear);
    }
    Ok(())
}

#[tauri::command]
fn is_discord_connected(state: tauri::State<'_, DiscordState>) -> bool {
    state.connected.load(std::sync::atomic::Ordering::Relaxed)
}

#[tauri::command]
fn hide_window(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    Ok(())
}

fn get_process_pss(_pid: sysinfo::Pid) -> u64 {
    #[cfg(target_os = "linux")]
    {
        let path = format!("/proc/{}/smaps_rollup", _pid);
        if let Ok(content) = std::fs::read_to_string(path) {
            for line in content.lines() {
                if line.starts_with("Pss:") {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if let Some(kb) = parts.get(1).and_then(|p| p.parse::<u64>().ok()) {
                        return kb * 1024;
                    }
                }
            }
        }
    }
    0
}

fn respond_with_cors(request: tiny_http::Request, status: u16, body: &str) {
    let mut resp = Response::from_string(body).with_status_code(status);
    resp.add_header(Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap());
    resp.add_header(Header::from_bytes(&b"Access-Control-Allow-Methods"[..], &b"GET, OPTIONS"[..]).unwrap());
    resp.add_header(Header::from_bytes(&b"Access-Control-Allow-Headers"[..], &b"*"[..]).unwrap());
    let _ = request.respond(resp);
}

fn start_asset_server(port: u16) {
    let addr = format!("127.0.0.1:{}", port);
    std::thread::spawn(move || {
        match Server::http(&addr) {
            Ok(server) => {
                let server = std::sync::Arc::new(server);
                // Spawn 16 worker threads to handle requests in parallel without queue drops or timeouts
                for _ in 0..16 {
                    let server = server.clone();
                    std::thread::spawn(move || {
                        for request in server.incoming_requests() {
                            handle_request(request);
                        }
                    });
                }
            }
            Err(e) => {
                eprintln!("Failed to start asset server on {}: {}", addr, e);
            }
        }
    });
}

fn handle_request(request: tiny_http::Request) {
    // Handle CORS preflight
    if request.method() == &tiny_http::Method::Options {
        let response = Response::empty(204)
            .with_header(
                Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap(),
            )
            .with_header(
                Header::from_bytes(&b"Access-Control-Allow-Methods"[..], &b"GET, OPTIONS"[..])
                    .unwrap(),
            )
            .with_header(
                Header::from_bytes(&b"Access-Control-Allow-Headers"[..], &b"*"[..]).unwrap(),
            );
        let _ = request.respond(response);
        return;
    }

    let url_str = format!("http://127.0.0.1:1422{}", request.url()); // TODO: Pass port to handle_request if needed
    let Ok(url) = Url::parse(&url_str) else {
        respond_with_cors(request, 400, "Invalid URL");
        return;
    };

    let path_query = url.path();

    if path_query == "/proxy" {
        if let Some((_, target_url)) = url.query_pairs().find(|(k, _)| k == "url") {
            let target_url = target_url.to_string();
            
            let mut range_header = None;
            for header in request.headers() {
                if header.field.as_str().to_ascii_lowercase() == "range" {
                    range_header = Some(header.value.to_string());
                }
            }

            let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<u8>, String>>();
            let (headers_tx, headers_rx) = std::sync::mpsc::channel::<(u16, String, Option<u64>, Option<String>)>();

            std::thread::spawn(move || {
                tauri::async_runtime::block_on(async {
                    use futures_util::StreamExt;
                    let client = reqwest::Client::new();
                    let mut req = client.get(&target_url)
                        .header(reqwest::header::USER_AGENT, "Mozilla/5.0");
                    if let Some(range) = range_header {
                        req = req.header("Range", range);
                    }
                    
                    match req.send().await {
                        Ok(resp) => {
                            let status = resp.status().as_u16();
                            let content_type = resp.headers()
                                .get("content-type")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("audio/mpeg")
                                .to_string();
                            let content_length = resp.headers()
                                .get("content-length")
                                .and_then(|v| v.to_str().ok())
                                .and_then(|v| v.parse::<u64>().ok());
                            let content_range = resp.headers()
                                .get("content-range")
                                .and_then(|v| v.to_str().ok())
                                .map(|v| v.to_string());

                            let _ = headers_tx.send((status, content_type, content_length, content_range));

                            let mut stream = resp.bytes_stream();
                            while let Some(chunk_result) = stream.next().await {
                                match chunk_result {
                                    Ok(chunk) => {
                                        if tx.send(Ok(chunk.to_vec())).is_err() {
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        let _ = tx.send(Err(e.to_string()));
                                        break;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            let _ = headers_tx.send((500, "text/plain".to_string(), None, None));
                            let _ = tx.send(Err(e.to_string()));
                        }
                    }
                });
            });

            if let Ok((status, content_type, content_length, content_range)) = headers_rx.recv() {
                struct ChannelReader {
                    receiver: std::sync::mpsc::Receiver<Result<Vec<u8>, String>>,
                    current_chunk: Option<Vec<u8>>,
                    offset: usize,
                }

                impl std::io::Read for ChannelReader {
                    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                        if self.current_chunk.is_none() {
                            match self.receiver.recv() {
                                Ok(Ok(chunk)) => {
                                    self.current_chunk = Some(chunk);
                                    self.offset = 0;
                                }
                                Ok(Err(e)) => {
                                    return Err(std::io::Error::new(std::io::ErrorKind::Other, e));
                                }
                                Err(_) => {
                                    return Ok(0);
                                }
                            }
                        }

                        if let Some(chunk) = &self.current_chunk {
                            let available = chunk.len() - self.offset;
                            let to_write = std::cmp::min(buf.len(), available);
                            buf[..to_write].copy_from_slice(&chunk[self.offset..self.offset + to_write]);
                            self.offset += to_write;
                            if self.offset >= chunk.len() {
                                self.current_chunk = None;
                            }
                            Ok(to_write)
                        } else {
                            Ok(0)
                        }
                    }
                }

                let reader = ChannelReader {
                    receiver: rx,
                    current_chunk: None,
                    offset: 0,
                };

                let mut response = Response::new(
                    tiny_http::StatusCode(status),
                    vec![
                        Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes()).unwrap(),
                        Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap(),
                        Header::from_bytes(&b"Access-Control-Allow-Headers"[..], &b"*"[..]).unwrap(),
                        Header::from_bytes(&b"Access-Control-Allow-Methods"[..], &b"GET, OPTIONS"[..]).unwrap(),
                        Header::from_bytes(&b"Access-Control-Expose-Headers"[..], &b"Content-Range, Accept-Ranges, Content-Length"[..]).unwrap(),
                        Header::from_bytes(&b"Accept-Ranges"[..], &b"bytes"[..]).unwrap(),
                        Header::from_bytes(&b"Cache-Control"[..], &b"no-cache, no-store, must-revalidate"[..]).unwrap(),
                        Header::from_bytes(&b"Pragma"[..], &b"no-cache"[..]).unwrap(),
                        Header::from_bytes(&b"Expires"[..], &b"0"[..]).unwrap(),
                        Header::from_bytes(&b"Vary"[..], &b"Range"[..]).unwrap(),
                    ],
                    reader,
                    content_length.map(|l| l as usize),
                    None,
                );

                if let Some(cr) = content_range {
                    response.add_header(Header::from_bytes(&b"Content-Range"[..], cr.as_bytes()).unwrap());
                }

                let _ = request.respond(response);
                return;
            }
        }
        respond_with_cors(request, 500, "Proxy Failed");
        return;
    }

    let query = url.query().unwrap_or("");
    let is_thumb = query.contains("thumb=1");
    let requested_size = url.query_pairs()
        .find(|(k, _)| k == "size")
        .and_then(|(_, v)| v.parse::<u32>().ok())
        .unwrap_or(256);
    
    let is_lowend = query.contains("lowend=1");
    let requested_size = if is_lowend && requested_size >= 100 { (requested_size as f32 * 0.5) as u32 } else { requested_size };

    let decoded_path = percent_decode_str(path_query)
        .decode_utf8_lossy()
        .to_string();

    #[cfg(windows)]
    let mut decoded_path = decoded_path;
    #[cfg(windows)]
    if decoded_path.starts_with('/') && decoded_path.chars().nth(2) == Some(':') {
        decoded_path.remove(0);
    }

    let path = Path::new(&decoded_path);

    if !path.exists() {
        respond_with_cors(request, 404, "Not Found");
        return;
    }

    let final_path = path;

    // Handle cover art extraction
    if is_thumb {
        if let Some(compressed_data) = get_cover_art_bytes(final_path, requested_size, is_lowend) {
            let mut response = Response::from_data(compressed_data);
            response.add_header(
                Header::from_bytes(&b"Content-Type"[..], b"image/jpeg").unwrap(),
            );
            response.add_header(
                Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap(),
            );
            response.add_header(
                Header::from_bytes(&b"Cache-Control"[..], &b"public, max-age=604800, immutable"[..]).unwrap(),
            );
            let _ = request.respond(response);
            return;
        }

        respond_with_cors(request, 404, "No Cover");
        return;
    }

    let ext = final_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let content_type = match ext.as_str() {
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    };

    // Range support for seeking
    let mut range_start = 0;
    let mut range_end = None;
    let mut is_range = false;

    for header in request.headers() {
        if header.field.as_str().to_ascii_lowercase() == "range" {
            let val = header.value.as_str();
            if val.starts_with("bytes=") {
                let parts: Vec<&str> = val[6..].split('-').collect();
                if let Ok(s) = parts[0].parse::<u64>() {
                    range_start = s;
                    is_range = true;
                }
                if parts.len() > 1 && !parts[1].is_empty() {
                    if let Ok(e) = parts[1].parse::<u64>() {
                        range_end = Some(e);
                    }
                }
            }
        }
    }

    if let Ok(mut file) = fs::File::open(final_path) {
        use std::io::{Read, Seek, SeekFrom};
        let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        let end = range_end.unwrap_or(file_len.saturating_sub(1));

        let length = if end >= range_start {
            end - range_start + 1
        } else {
            0
        };

        let is_head = request.method() == &tiny_http::Method::Head;

        if is_range {
            
            let headers = vec![
                Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes()).unwrap(),
                Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap(),
                Header::from_bytes(&b"Access-Control-Expose-Headers"[..], &b"Content-Range, Accept-Ranges, Content-Length"[..]).unwrap(),
                Header::from_bytes(&b"Accept-Ranges"[..], &b"bytes"[..]).unwrap(),
                Header::from_bytes(
                    &b"Content-Range"[..],
                    format!("bytes {}-{}/{}", range_start, end, file_len).as_bytes(),
                )
                .unwrap(),
                Header::from_bytes(&b"Cache-Control"[..], &b"no-cache, no-store, must-revalidate"[..]).unwrap(),
                Header::from_bytes(&b"Pragma"[..], &b"no-cache"[..]).unwrap(),
                Header::from_bytes(&b"Expires"[..], &b"0"[..]).unwrap(),
                Header::from_bytes(&b"Vary"[..], &b"Range"[..]).unwrap(),
            ];

            if is_head {
                let response = tiny_http::Response::new(
                    tiny_http::StatusCode(206),
                    headers,
                    std::io::empty(),
                    Some(length as usize),
                    None,
                )
                .with_chunked_threshold(usize::MAX);
                let _ = request.respond(response);
            } else {
                let _ = file.seek(SeekFrom::Start(range_start));
                let chunked_reader = file.take(length as u64);
                let response = tiny_http::Response::new(
                    tiny_http::StatusCode(206),
                    headers,
                    chunked_reader,
                    Some(length as usize),
                    None,
                )
                .with_chunked_threshold(usize::MAX);
                let _ = request.respond(response);
            }
        } else {
            
            let headers = vec![
                Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes()).unwrap(),
                Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap(),
                Header::from_bytes(&b"Access-Control-Expose-Headers"[..], &b"Content-Range, Accept-Ranges, Content-Length"[..]).unwrap(),
                Header::from_bytes(&b"Accept-Ranges"[..], &b"bytes"[..]).unwrap(),
                Header::from_bytes(&b"Cache-Control"[..], &b"no-cache, no-store, must-revalidate"[..]).unwrap(),
                Header::from_bytes(&b"Pragma"[..], &b"no-cache"[..]).unwrap(),
                Header::from_bytes(&b"Expires"[..], &b"0"[..]).unwrap(),
                Header::from_bytes(&b"Vary"[..], &b"Range"[..]).unwrap(),
            ];

            if is_head {
                let response = tiny_http::Response::new(
                    tiny_http::StatusCode(200),
                    headers,
                    std::io::empty(),
                    Some(file_len as usize),
                    None,
                )
                .with_chunked_threshold(usize::MAX);
                let _ = request.respond(response);
            } else {
                let mut response = Response::from_file(file)
                    .with_chunked_threshold(usize::MAX);
                for h in headers {
                    if h.field.as_str().to_ascii_lowercase() != "content-length" {
                        response.add_header(h);
                    }
                }
                let _ = request.respond(response);
            }
        }
    } else {
        respond_with_cors(request, 403, "Forbidden");
    }
}

#[tauri::command]
async fn fetch_lyrics(query: String) -> Result<Option<String>, String> {
    let clean_query = query
        .replace('·', " ")
        .replace('•', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    // 1. Check LRCLIB for line-by-line synced lyrics (or plain text fallback)
    let lrclib_url = format!(
        "https://lrclib.net/api/search?q={}",
        urlencoding::encode(&clean_query)
    );

    if let Ok(resp) = client
        .get(&lrclib_url)
        .header("User-Agent", "Mewsic/1.0.0 (https://github.com/xeoniii/Mewsic)")
        .send()
        .await
    {
        if let Ok(data) = resp.json::<serde_json::Value>().await {
            if let Some(results) = data.as_array() {
                if !results.is_empty() {
                    let best = &results[0];
                    let synced = best.get("syncedLyrics").and_then(|v| v.as_str());
                    let plain = best.get("plainLyrics").and_then(|v| v.as_str());

                    if let Some(s) = synced {
                        let clean = s.trim();
                        if !clean.is_empty() {
                            return Ok(Some(clean.to_string()));
                        }
                    }

                    if let Some(p) = plain {
                        let clean = p.trim();
                        if !clean.is_empty() {
                            return Ok(Some(clean.to_string()));
                        }
                    }
                }
            }
        }
    }

    // 2. Fallback to NetEase for standard line-by-line synced lyrics
    let netease_search_url = format!(
        "https://music.163.com/api/cloudsearch/pc?s={}&type=1&offset=0&limit=3",
        urlencoding::encode(&clean_query)
    );

    if let Ok(resp) = client
        .get(&netease_search_url)
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
        .header("Referer", "https://music.163.com")
        .send()
        .await
    {
        if let Ok(data) = resp.json::<serde_json::Value>().await {
            if let Some(songs) = data["result"]["songs"].as_array() {
                if let Some(first_song) = songs.first() {
                    if let Some(song_id) = first_song["id"].as_i64() {
                        let lyric_url = format!(
                            "https://music.163.com/api/song/lyric?id={}&lv=1&kv=1&tv=-1",
                            song_id
                        );
                        if let Ok(lyric_resp) = client
                            .get(&lyric_url)
                            .header("User-Agent", "Mozilla/5.0")
                            .header("Referer", "https://music.163.com")
                            .send()
                            .await
                        {
                            if let Ok(lyric_data) = lyric_resp.json::<serde_json::Value>().await {
                                if let Some(lrc_raw) = lyric_data["lrc"]["lyric"].as_str() {
                                    let clean = lrc_raw.trim();
                                    if !clean.is_empty() {
                                        return Ok(Some(clean.to_string()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(None)
}

#[tauri::command]
async fn fetch_image_as_base64(url: String) -> Result<String, String> {
    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .header("User-Agent", "Mozilla/5.0")
        .send()
        .await
        .map_err(|e| format!("Failed to fetch image: {}", e))?;

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .to_string();

    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    let b64 = general_purpose::STANDARD.encode(bytes);

    Ok(format!("data:{};base64,{}", content_type, b64))
}

#[tauri::command]
fn minimize_window(window: tauri::Window) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
fn toggle_maximize_window(window: tauri::Window) -> Result<(), String> {
    if window.is_maximized().unwrap_or(false) {
        window.unmaximize().map_err(|e| e.to_string())?;
        let _ = window.emit("maximized-changed", false);
        Ok(())
    } else {
        window.maximize().map_err(|e| e.to_string())?;
        let _ = window.emit("maximized-changed", true);
        Ok(())
    }
}

#[tauri::command]
fn close_window(window: tauri::Window) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

#[tauri::command]
fn show_window(window: tauri::Window) -> Result<(), String> {
    window.show().map_err(|e| e.to_string())?;
    let _ = window.set_focus();
    Ok(())
}

#[tauri::command]
fn is_window_maximized(window: tauri::Window) -> Result<bool, String> {
    Ok(window.is_maximized().unwrap_or(false))
}

#[tauri::command]
fn set_window_decorations(window: tauri::Window, decorations: bool) -> Result<(), String> {
    window.set_decorations(decorations).map_err(|e| e.to_string())
}

#[tauri::command]
fn start_window_drag(window: tauri::Window) -> Result<(), String> {
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
fn clear_image_cache() -> Result<(), String> {
    if let Ok(mut lock) = COVER_MEM_CACHE.lock() {
        if let Some(ref mut map) = *lock {
            map.clear();
        }
    }
    if let Ok(lock) = COVERS_CACHE_DIR.lock() {
        if let Some(dir) = &*lock {
            if dir.exists() {
                let _ = fs::remove_dir_all(dir);
                let _ = fs::create_dir_all(dir);
            }
        }
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LibraryCleanResult {
    pub missing_paths: Vec<String>,
    pub temp_files_removed: usize,
}

#[tauri::command]
fn clean_library_files(file_paths: Vec<String>, music_dir: Option<String>) -> Result<LibraryCleanResult, String> {
    let missing_paths: Vec<String> = file_paths
        .into_iter()
        .filter(|p| !Path::new(p).exists())
        .collect();

    let mut temp_files_removed = 0;
    if let Some(md) = music_dir {
        let dir = PathBuf::from(&md);
        if dir.exists() {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                        let ext_lower = ext.to_lowercase();
                        if ext_lower == "part" || ext_lower == "ytdl" || ext_lower == "tmp" {
                            if fs::remove_file(&path).is_ok() {
                                temp_files_removed += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(LibraryCleanResult {
        missing_paths,
        temp_files_removed,
    })
}

#[tauri::command]
async fn start_oauth_server(port: u16) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let server = Server::http(format!("127.0.0.1:{}", port))
            .map_err(|e| format!("Failed to bind server: {}", e))?;

        let start = std::time::Instant::now();
        
        while start.elapsed().as_secs() < 180 {
            if let Ok(Some(request)) = server.try_recv() {
                let url = request.url().to_string();
                
                let response_html = r#"
                    <html>
                    <body style="background:#000;color:#1DB954;font-family:sans-serif;display:flex;align-items:center;justify-content:center;height:100vh;">
                        <h2>Authorization successful! You can close this tab and return to Mewsic.</h2>
                        <script>setTimeout(() => window.close(), 1000);</script>
                    </body>
                    </html>
                "#;
                
                let response = Response::from_string(response_html)
                    .with_header(Header::from_bytes(&b"Content-Type"[..], &b"text/html"[..]).unwrap());
                
                let _ = request.respond(response);

                if let Some(query_idx) = url.find('?') {
                    let query = &url[query_idx + 1..];
                    for pair in query.split('&') {
                        let mut kv = pair.split('=');
                        if let (Some(k), Some(v)) = (kv.next(), kv.next()) {
                            if k == "code" {
                                return Ok(v.to_string());
                            }
                        }
                    }
                }
                return Err("No code found in callback".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        
        Err("Timeout waiting for authorization".into())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn fetch_spotify_playlist(url: String) -> Result<String, String> {
    // Derive the embed URL from any playlist or album link
    let embed_url = if url.starts_with("https://open.spotify.com/playlist/") {
        let id = url
            .trim_start_matches("https://open.spotify.com/playlist/")
            .split('?').next().unwrap_or("").to_string();
        if id.is_empty() {
            return Err("Invalid Spotify playlist URL.".into());
        }
        format!("https://open.spotify.com/embed/playlist/{}", id)
    } else if url.starts_with("https://open.spotify.com/album/") {
        let id = url
            .trim_start_matches("https://open.spotify.com/album/")
            .split('?').next().unwrap_or("").to_string();
        if id.is_empty() {
            return Err("Invalid Spotify album URL.".into());
        }
        format!("https://open.spotify.com/embed/album/{}", id)
    } else if url.starts_with("https://open.spotify.com/track/") {
        let id = url
            .trim_start_matches("https://open.spotify.com/track/")
            .split('?').next().unwrap_or("").to_string();
        if id.is_empty() {
            return Err("Invalid Spotify track URL.".into());
        }
        format!("https://open.spotify.com/embed/track/{}", id)
    } else {
        return Err("Invalid Spotify URL. Must be a public playlist, album, or track link.".into());
    };

    let mut cmd = std::process::Command::new("curl");
    cmd.args(&[
        "-s",
        "-L",
        "-A", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
        "-H", "Accept: text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        "-H", "Accept-Language: en-US,en;q=0.5",
        &embed_url,
    ]);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd.output().map_err(|e| format!("Failed to execute curl: {}", e))?;
    let html = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;

    // The embed page exposes all data in a __NEXT_DATA__ JSON script tag
    let re = regex::Regex::new(r#"(?s)<script[^>]*id="__NEXT_DATA__"[^>]*>(.*?)</script>"#).unwrap();
    if let Some(caps) = re.captures(&html) {
        if let Some(json_match) = caps.get(1) {
            return Ok(json_match.as_str().to_string());
        }
    }

    Err(format!(
        "Could not find playlist metadata. Make sure the playlist is Public. (embed page length: {})",
        html.len()
    ))
}

#[derive(Clone, Serialize)]
struct SpotifyImportProgress {
    playlist_id: String,
    track_index: usize,
    track_total: usize,
    track_title: String,
    file_path: String, // empty if still in progress, filled when done
    error: Option<String>,
}

async fn fetch_track_cover_art(spotify_uri: &str) -> Option<String> {
    if !spotify_uri.starts_with("spotify:track:") {
        return None;
    }
    let id = spotify_uri.trim_start_matches("spotify:track:");
    let embed_url = format!("https://open.spotify.com/embed/track/{}", id);

    let mut cmd = std::process::Command::new("curl");
    cmd.args(&[
        "-s", "-L",
        "-A", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
        "-H", "Accept: text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        "-H", "Accept-Language: en-US,en;q=0.5",
        &embed_url,
    ]);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let output = cmd.output().ok()?;
    let html = String::from_utf8(output.stdout).ok()?;
    let re = regex::Regex::new(r#"(?s)<script[^>]*id="__NEXT_DATA__"[^>]*>(.*?)</script>"#).ok()?;
    let json_str = re.captures(&html)?.get(1)?.as_str().to_string();
    let embed_data: serde_json::Value = serde_json::from_str(&json_str).ok()?;
    let entity = embed_data.pointer("/props/pageProps/state/data/entity")?;
    
    entity.pointer("/coverArt/sources/0/url")
        .or_else(|| entity.pointer("/visualIdentity/image/0/url"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

#[tauri::command]
async fn import_spotify_playlist(
    app_handle: tauri::AppHandle,
    url: String,
    music_dir: String,
    playlist_id: String,
) -> Result<serde_json::Value, String> {
    use std::process::{Command, Stdio};
    use std::io::{BufRead, BufReader};

    // ── Step 1: Fetch embed JSON ─────────────────────────────────────────────
    let embed_url = if url.starts_with("https://open.spotify.com/playlist/") {
        let id = url.trim_start_matches("https://open.spotify.com/playlist/")
            .split('?').next().unwrap_or("").to_string();
        format!("https://open.spotify.com/embed/playlist/{}", id)
    } else if url.starts_with("https://open.spotify.com/album/") {
        let id = url.trim_start_matches("https://open.spotify.com/album/")
            .split('?').next().unwrap_or("").to_string();
        format!("https://open.spotify.com/embed/album/{}", id)
    } else {
        return Err("Invalid Spotify URL.".into());
    };

    let mut curl_cmd = Command::new("curl");
    curl_cmd.args(&[
        "-s", "-L",
        "-A", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
        "-H", "Accept-Language: en-US,en;q=0.5",
        &embed_url,
    ]);
    #[cfg(target_os = "windows")]
    { use std::os::windows::process::CommandExt; curl_cmd.creation_flags(0x08000000); }

    let curl_out = curl_cmd.output().map_err(|e| format!("curl failed: {}", e))?;
    let html = String::from_utf8(curl_out.stdout).map_err(|e| e.to_string())?;

    let re = regex::Regex::new(r#"(?s)<script[^>]*id="__NEXT_DATA__"[^>]*>(.*?)</script>"#).unwrap();
    let json_str = re.captures(&html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .ok_or_else(|| "Could not find embed data. Is the playlist public?".to_string())?;

    let embed_data: serde_json::Value = serde_json::from_str(&json_str)
        .map_err(|e| format!("JSON parse error: {}", e))?;

    let entity = embed_data
        .pointer("/props/pageProps/state/data/entity")
        .ok_or("Could not find entity in embed data")?;

    let playlist_name = entity.get("name")
        .or_else(|| entity.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("Imported Playlist")
        .to_string();

    let cover_art_url = entity
        .pointer("/coverArt/sources/0/url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let track_list = entity.get("trackList")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let playable_tracks: Vec<&serde_json::Value> = track_list.iter()
        .filter(|t| t.get("isPlayable").and_then(|v| v.as_bool()).unwrap_or(false)
            && t.get("title").and_then(|v| v.as_str()).is_some())
        .collect();

    let total = playable_tracks.len();
    if total == 0 {
        return Err("No playable tracks found in this playlist.".into());
    }

    let yt_dlp_path = get_yt_dlp_path(&app_handle).await;
    let ffmpeg_path = get_ffmpeg_path(&app_handle).await;

    // Fetch cover art bytes once for all tracks
    let cover_bytes: Option<Vec<u8>> = if !cover_art_url.is_empty() {
        match reqwest::get(&cover_art_url).await {
            Ok(resp) => resp.bytes().await.ok().map(|b| b.to_vec()),
            Err(_) => None,
        }
    } else {
        None
    };

    let mut saved_paths: Vec<serde_json::Value> = Vec::new();

    for (idx, track) in playable_tracks.iter().enumerate() {
        let title = track.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown").to_string();
        let artist = track.get("subtitle").and_then(|v| v.as_str()).unwrap_or("Unknown Artist").to_string();
        let duration_ms = track.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);
        let spotify_uri = track.get("uri").and_then(|v| v.as_str()).unwrap_or("").to_string();

        let mut track_cover_bytes = cover_bytes.clone();
        let mut track_cover_url = cover_art_url.clone();

        if !spotify_uri.is_empty() {
            if let Some(individual_cover) = fetch_track_cover_art(&spotify_uri).await {
                if let Ok(resp) = reqwest::get(&individual_cover).await {
                    if let Ok(b) = resp.bytes().await {
                        track_cover_bytes = Some(b.to_vec());
                        track_cover_url = individual_cover;
                    }
                }
            }
        }

        // Emit progress: starting this track
        let _ = app_handle.emit("spotify-import-progress", SpotifyImportProgress {
            playlist_id: playlist_id.clone(),
            track_index: idx,
            track_total: total,
            track_title: title.clone(),
            file_path: String::new(),
            error: None,
        });

        let safe_title = title.replace('/', "_").replace('\\', "_");
        let safe_artist = artist.replace('/', "_").replace('\\', "_");
        let filename = format!("{} - {}.mp3", safe_artist, safe_title);
        let target_path = PathBuf::from(&music_dir).join(&filename);

        if !target_path.exists() {
            // Search YouTube and download
            let query = format!("ytsearch1:{} {} official audio", artist, title);
            let mut args = vec![
                "-4".to_string(),
                "--no-cache-dir".to_string(),
                "--no-check-certificates".to_string(),
                "--geo-bypass".to_string(),
                "--extractor-args".to_string(), "youtube:player-client=ios,android,web".to_string(),
                "--no-playlist".to_string(),
                "--prefer-ffmpeg".to_string(),
                "--newline".to_string(),
                "--progress".to_string(),
                "--extract-audio".to_string(),
                "--audio-format".to_string(), "mp3".to_string(),
                "--audio-quality".to_string(), "0".to_string(),
                "--output".to_string(), target_path.to_str().unwrap_or(&filename).to_string(),
            ];

            if ffmpeg_path.exists() {
                args.push("--ffmpeg-location".to_string());
                args.push(ffmpeg_path.to_str().unwrap().to_string());
            }
            args.push(query);

            let mut cmd = if yt_dlp_path.exists() {
                Command::new(&yt_dlp_path)
            } else {
                Command::new("yt-dlp")
            };
            cmd.args(&args);
            #[cfg(target_os = "windows")]
            { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); }
            cmd.stdout(Stdio::piped());
            cmd.stderr(Stdio::null());

            if let Ok(mut child) = cmd.spawn() {
                if let Some(stdout) = child.stdout.take() {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().flatten() {
                        if line.contains("[download]") && line.contains("%") {
                            // Forward download progress
                            let _ = app_handle.emit("spotify-import-progress", SpotifyImportProgress {
                                playlist_id: playlist_id.clone(),
                                track_index: idx,
                                track_total: total,
                                track_title: format!("Downloading: {}", title),
                                file_path: String::new(),
                                error: None,
                            });
                        }
                    }
                }
                let _ = child.wait();
            }
        }

        if target_path.exists() {
            // Tag the file with Spotify metadata + lyrics + cover
            if let Ok(mut tagged_file) = lofty::read_from_path(&target_path) {
                let tag = match tagged_file.primary_tag_mut() {
                    Some(t) => t,
                    None => {
                        let t_type = tagged_file.primary_tag_type();
                        tagged_file.insert_tag(Tag::new(t_type));
                        tagged_file.primary_tag_mut().unwrap()
                    }
                };

                tag.insert_text(ItemKey::TrackTitle, title.clone());
                tag.insert_text(ItemKey::TrackArtist, artist.clone());
                tag.insert_text(ItemKey::AlbumTitle, playlist_name.clone());

                let comment = format!("mws-id:{}\nmws-provider:spotify", spotify_uri);
                tag.insert_text(ItemKey::Comment, comment);

                // Fetch and embed lyrics (clean line LRC into MP3 tag)
                let search_q = format!("{} {}", artist, title);
                if let Ok(Some(lyrics_text)) = fetch_lyrics(search_q).await {
                    handle_downloaded_lyrics(&lyrics_text, tag);
                }

                // Embed cover art
                if let Some(ref bytes) = track_cover_bytes {
                    let picture = Picture::new_unchecked(
                        PictureType::CoverFront,
                        Some(MimeType::Jpeg),
                        None,
                        bytes.clone(),
                    );
                    tag.push_picture(picture);
                }

                let _ = tagged_file.save_to_path(&target_path);
            }

            let path_str = target_path.to_string_lossy().to_string();
            saved_paths.push(serde_json::json!({
                "filePath": path_str,
                "title": title,
                "artist": artist,
                "album": playlist_name,
                "duration": duration_ms / 1000,
                "spotifyUri": spotify_uri,
                "coverArt": track_cover_url,
            }));

            // Emit completion for this track
            let _ = app_handle.emit("spotify-import-progress", SpotifyImportProgress {
                playlist_id: playlist_id.clone(),
                track_index: idx,
                track_total: total,
                track_title: title.clone(),
                file_path: target_path.to_string_lossy().to_string(),
                error: None,
            });
        } else {
            let _ = app_handle.emit("spotify-import-progress", SpotifyImportProgress {
                playlist_id: playlist_id.clone(),
                track_index: idx,
                track_total: total,
                track_title: title.clone(),
                file_path: String::new(),
                error: Some("Download failed".to_string()),
            });
        }
    }

    Ok(serde_json::json!({
        "playlistName": playlist_name,
        "coverArt": cover_art_url,
        "tracks": saved_paths,
    }))
}

#[tauri::command]
fn force_quit(app_handle: tauri::AppHandle) {
    app_handle.exit(0);
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SystemAudioDevice {
    pub id: String,
    pub name: String,
    pub label: String,
}

#[tauri::command]
fn get_system_audio_devices() -> Result<Vec<SystemAudioDevice>, String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let output = std::process::Command::new("reg")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["query", r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render", "/s", "/v", "DeviceState"])
            .output()
            .map_err(|e| e.to_string())?;

        let text = String::from_utf8_lossy(&output.stdout);
        let mut active_guids = Vec::new();
        let mut current_guid = None;

        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with(r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{") {
                if let Some(start) = trimmed.find('{') {
                    if let Some(end) = trimmed.find('}') {
                        current_guid = Some(trimmed[start..=end].to_string());
                    }
                }
            } else if trimmed.starts_with("DeviceState") && (trimmed.ends_with("0x1") || trimmed.ends_with("0x00000001")) {
                if let Some(guid) = current_guid.take() {
                    active_guids.push(guid);
                }
            }
        }

        let mut devices = Vec::new();
        for guid in active_guids {
            let key = format!(r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{}\Properties", guid);

            let name_out = std::process::Command::new("reg")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["query", &key, "/v", "{a45c254e-df1c-4efd-8020-67d146a850e0},2"])
                .output();

            let friendly_name = if let Ok(ref out) = name_out {
                let s = String::from_utf8_lossy(&out.stdout);
                s.lines()
                    .find(|l| l.contains("REG_SZ"))
                    .and_then(|l| l.split("REG_SZ").nth(1))
                    .map(|v| v.trim().to_string())
                    .unwrap_or_else(|| "Audio Device".to_string())
            } else {
                "Audio Device".to_string()
            };

            let desc_out = std::process::Command::new("reg")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["query", &key, "/v", "{b3f8fa53-0004-438e-9003-51a46e139bfc},6"])
                .output();

            let adapter_desc = if let Ok(ref out) = desc_out {
                let s = String::from_utf8_lossy(&out.stdout);
                s.lines()
                    .find(|l| l.contains("REG_SZ"))
                    .and_then(|l| l.split("REG_SZ").nth(1))
                    .map(|v| v.trim().to_string())
            } else {
                None
            };

            let label = match adapter_desc {
                Some(ref d) if !d.is_empty() && d != &friendly_name => {
                    format!("{} ({})", friendly_name, d)
                }
                _ => friendly_name.clone(),
            };

            devices.push(SystemAudioDevice {
                id: format!("{{0.0.0.00000000}}.{}", guid),
                name: friendly_name,
                label,
            });
        }

        return Ok(devices);
    }

    #[cfg(not(target_os = "windows"))]
    {
        Ok(Vec::new())
    }
}

#[tauri::command]
fn set_system_audio_device(device_id: String) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        // Collect PID of the main Mewsic process and all child/descendant processes (WebView2 renderers & audio)
        let root_pid = std::process::id();
        let mut pids = vec![root_pid];

        let mut sys = System::new();
        sys.refresh_processes();

        let mut added = true;
        while added {
            added = false;
            for (p_pid, process) in sys.processes() {
                let u_pid = p_pid.as_u32();
                if !pids.contains(&u_pid) {
                    if let Some(parent) = process.parent() {
                        if pids.contains(&parent.as_u32()) {
                            pids.push(u_pid);
                            added = true;
                        }
                    }
                }
            }
        }

        let pids_list = pids
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(",");

        // Format device ID according to Windows Audio Policy requirements:
        // \\?\SWD#MMDEVAPI#{endpoint_guid}#{e6327cad-dcec-4949-ae8a-991e976a79d2}
        let trimmed = device_id.trim();
        let target_id = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
            String::new()
        } else if trimmed.starts_with(r"\\?\SWD#MMDEVAPI#") {
            trimmed.to_string()
        } else if trimmed.starts_with("{0.0.0.00000000}.") {
            format!(r"\\?\SWD#MMDEVAPI#{}#{{e6327cad-dcec-4949-ae8a-991e976a79d2}}", trimmed)
        } else if trimmed.starts_with('{') {
            format!(r"\\?\SWD#MMDEVAPI#{{0.0.0.00000000}}.{}#{{e6327cad-dcec-4949-ae8a-991e976a79d2}}", trimmed)
        } else {
            trimmed.to_string()
        };

        let safe_target_id = target_id.replace('\'', "''");

        let script = format!(
            r#"$Source = @'
using System;
using System.Runtime.InteropServices;

[Guid("ab3d4648-e242-459f-b02f-541c70306324")]
[InterfaceType(ComInterfaceType.InterfaceIsIInspectable)]
public interface IAudioPolicyConfigFactoryVariantFor21H2 {{
    int m1(); int m2(); int m3(); int m4(); int m5();
    int m6(); int m7(); int m8(); int m9(); int m10();
    int m11(); int m12(); int m13(); int m14(); int m15();
    int m16(); int m17(); int m18(); int m19();
    [PreserveSig] int SetPersistedDefaultAudioEndpoint(uint processId, int flow, int role, IntPtr deviceId);
    [PreserveSig] int GetPersistedDefaultAudioEndpoint(uint processId, int flow, int role, out IntPtr deviceId);
    [PreserveSig] int ClearAllPersistedApplicationDefaultEndpoints();
}}

[Guid("2a59116d-6c4f-45e0-a74f-707e3fef9258")]
[InterfaceType(ComInterfaceType.InterfaceIsIInspectable)]
public interface IAudioPolicyConfigFactoryVariantForDownlevel {{
    int m1(); int m2(); int m3(); int m4(); int m5();
    int m6(); int m7(); int m8(); int m9(); int m10();
    int m11(); int m12(); int m13(); int m14(); int m15();
    int m16(); int m17(); int m18(); int m19();
    [PreserveSig] int SetPersistedDefaultAudioEndpoint(uint processId, int flow, int role, IntPtr deviceId);
    [PreserveSig] int GetPersistedDefaultAudioEndpoint(uint processId, int flow, int role, out IntPtr deviceId);
    [PreserveSig] int ClearAllPersistedApplicationDefaultEndpoints();
}}

public class AudioRouter {{
    [DllImport("combase.dll")]
    public static extern int WindowsCreateString([MarshalAs(UnmanagedType.LPWStr)] string sourceString, int length, out IntPtr hstring);

    [DllImport("combase.dll")]
    public static extern int WindowsDeleteString(IntPtr hstring);

    [DllImport("combase.dll")]
    public static extern int RoGetActivationFactory(IntPtr activatableClassId, ref Guid iid, out IntPtr factory);

    public static int RouteProcesses(uint[] pids, string devId) {{
        string className = "Windows.Media.Internal.AudioPolicyConfig";
        IntPtr hClass = IntPtr.Zero;
        int hr = WindowsCreateString(className, className.Length, out hClass);
        if (hr != 0) return hr;

        IntPtr factoryPtr = IntPtr.Zero;
        Guid iid21H2 = new Guid("ab3d4648-e242-459f-b02f-541c70306324");
        hr = RoGetActivationFactory(hClass, ref iid21H2, out factoryPtr);
        bool isDownlevel = false;

        if (hr != 0 || factoryPtr == IntPtr.Zero) {{
            Guid iidDownlevel = new Guid("2a59116d-6c4f-45e0-a74f-707e3fef9258");
            hr = RoGetActivationFactory(hClass, ref iidDownlevel, out factoryPtr);
            isDownlevel = true;
        }}
        WindowsDeleteString(hClass);

        if (hr != 0 || factoryPtr == IntPtr.Zero) return hr;

        IntPtr hDev = IntPtr.Zero;
        if (!string.IsNullOrEmpty(devId) && devId != "default") {{
            WindowsCreateString(devId, devId.Length, out hDev);
        }}

        try {{
            foreach (uint pid in pids) {{
                if (isDownlevel) {{
                    var f = (IAudioPolicyConfigFactoryVariantForDownlevel)Marshal.GetObjectForIUnknown(factoryPtr);
                    f.SetPersistedDefaultAudioEndpoint(pid, 0, 0, hDev);
                    f.SetPersistedDefaultAudioEndpoint(pid, 0, 1, hDev);
                    f.SetPersistedDefaultAudioEndpoint(pid, 0, 2, hDev);
                }} else {{
                    var f = (IAudioPolicyConfigFactoryVariantFor21H2)Marshal.GetObjectForIUnknown(factoryPtr);
                    f.SetPersistedDefaultAudioEndpoint(pid, 0, 0, hDev);
                    f.SetPersistedDefaultAudioEndpoint(pid, 0, 1, hDev);
                    f.SetPersistedDefaultAudioEndpoint(pid, 0, 2, hDev);
                }}
            }}
            return 0;
        }} finally {{
            if (hDev != IntPtr.Zero) WindowsDeleteString(hDev);
            Marshal.Release(factoryPtr);
        }}
    }}
}}
'@;
Add-Type -TypeDefinition $Source -ErrorAction SilentlyContinue;
[AudioRouter]::RouteProcesses(@({}), '{}');
"#,
            pids_list,
            safe_target_id
        );

        let output = std::process::Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .map_err(|e| e.to_string())?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Failed to switch audio device: {}", err));
        }
    }
    Ok(())
}

#[tauri::command]
fn open_sound_settings() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let _ = std::process::Command::new("explorer")
            .creation_flags(CREATE_NO_WINDOW)
            .arg("ms-settings:sound")
            .spawn();
    }
    Ok(())
}

fn main() {
    // ── Migrate legacy app data to centralized %APPDATA%\Mewsic ─────────
    migrate_legacy_data();

    #[cfg(target_os = "windows")]
    {
        let webview_dir = get_mewsic_webview_dir();
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &webview_dir);
    }

    #[cfg(target_os = "linux")]
    {
        // Disable WebKitGTK's native MPRIS integration to prevent duplicate entries
        std::env::set_var("WEBKIT_DISABLE_MPRIS", "1");
        std::env::set_var("WEBKIT_DISABLE_MPRIS_PLUGIN", "1");
        
        // Memory-saving tweaks for WebKitGTK
        std::env::set_var("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS", "1");
        std::env::set_var("G_SLICE", "always-malloc");
        std::env::set_var("MALLOC_CHECK_", "0");
        
        // Aggrersive memory pressure settings (reclaim memory faster)
        // format: "threshold_mb,threshold_percentage,kill_threshold_mb"
        std::env::set_var("WEBKIT_MEMORY_PRESSURE_SETTINGS", "128,15,512");

        // Tune PulseAudio / PipeWire latency buffer (in milliseconds)
        // High CPU load can cause audio underruns/crackling if the buffer is too small.
        // A larger buffer (200ms) prevents static/stuttering under heavy CPU utilization.
        std::env::set_var("PULSE_LATENCY_MSEC", "200");

        // Prevent Wayland Error 71 (Protocol error) crashes on Wayland compositors (e.g. Bazzite, GNOME)
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");

        // Disable VA-API hardware video acceleration to prevent gst-plugin-scanner crashes/freezes on Intel graphics
        std::env::set_var("LIBVA_DRIVER_NAME", "disabled");
        std::env::set_var("GST_VAAPI_ALL_DRIVERS", "0");
    }


    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_localhost::Builder::new(1421).build())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
            // Forward any file paths passed to the already-running instance
            for arg in args.iter().skip(1) {
                let path = arg.trim().to_string();
                if !path.starts_with('-') && !path.is_empty() {
                    let _ = app.emit("open-file", &path);
                }
            }
        }))
        .manage(DiscordState::new())
        .manage(AppState {
            tray_enabled: AtomicBool::new(true),
            dev_mode_enabled: AtomicBool::new(false),
            active_downloads: Mutex::new(std::collections::HashMap::new()),
            is_updating_dependencies: AtomicBool::new(false),
            dependency_update_status: Mutex::new(String::new()),
            http_client: Mutex::new(None),
            download_semaphore: Arc::new(tokio::sync::Semaphore::new(2)), // Max 2 concurrent downloads
        })
        .manage(HarbourState {
            token: Mutex::new(None),
            token_expiry: Mutex::new(0),
        })
        .setup(|app| {
            // ── Initialize Cover Cache Directory ──────────────────────
            let covers_dir = get_mewsic_covers_dir();
            let _ = fs::create_dir_all(&covers_dir);
            if let Ok(mut lock) = COVERS_CACHE_DIR.lock() {
                *lock = Some(covers_dir);
            }

            // ── Startup Cleanup: Remove stale .part/.ytdl/.temp files from previous crashed downloads
            if let Some(music_dir) = app.path().audio_dir().ok() {
                let music_dir = music_dir.join("Mewsic").join("Music");
                if music_dir.exists() {
                    let _ = fs::read_dir(&music_dir)
                        .map(|entries| {
                            for entry in entries.flatten() {
                                let path = entry.path();
                                let name = path.file_name().unwrap_or_default().to_string_lossy();
                                if name.ends_with(".part")
                                    || name.ends_with(".ytdl")
                                    || name.ends_with(".temp")
                                    || name.ends_with(".download.part")
                                    || name.ends_with(".m4a.part")
                                {
                                    let _ = fs::remove_file(&path);
                                }
                            }
                        });
                }
            }


            // ── Local Asset Server (tiny_http) ────────────────────────
            start_asset_server(1422);

            // Emit any file paths passed on cold start (double-clicked file)
            let cold_args: Vec<String> = std::env::args().skip(1).collect();
            for arg in &cold_args {
                let path = arg.trim().to_string();
                if !path.starts_with('-') && !path.is_empty() {
                    let handle = app.handle().clone();
                    let p = path.clone();
                    std::thread::spawn(move || {
                        // Short delay to let the webview finish loading before the event fires
                        std::thread::sleep(std::time::Duration::from_millis(1200));
                        let _ = handle.emit("open-file", &p);
                    });
                }
            }

            // ── OS Media Controls (MPRIS / SMTC / Now Playing) ────────
            let media_state = MediaManagerState::new(app.handle().clone());
            app.manage(media_state);

            let quit_i = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>).unwrap();
            let show_i =
                MenuItem::with_id(app, "show", "Show Mewsic", true, None::<&str>).unwrap();
            let menu = Menu::with_items(app, &[&show_i, &quit_i]).unwrap();
            let icon = app.default_window_icon().unwrap().clone();

            let _tray = TrayIconBuilder::with_id("main_tray")
                .icon(icon.clone())
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    if event.id().as_ref() == "quit" {
                        app.exit(0);
                    } else if event.id().as_ref() == "show" {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.unminimize();
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button, .. } = event {
                        if button == MouseButton::Left {
                            let app = tray.app_handle();
                            if let Some(window) = app.get_webview_window("main") {
                                let _ = window.unminimize();
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                    }
                })
                .build(app)
                .unwrap();

            // Force the window icon for the main window (helps with dock icons on some Linux DEs)
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_icon(icon);
                let _ = window.maximize();
                let win_clone = window.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    let _ = win_clone.show();
                });
            }

            {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    let mut sys = System::new_all();
                    let pid = sysinfo::get_current_pid().unwrap();
                    
                    loop {
                        if !handle.state::<AppState>().dev_mode_enabled.load(Ordering::Relaxed) {
                            std::thread::sleep(std::time::Duration::from_millis(1000));
                            continue;
                        }

                        // Refresh only processes and CPU statistics, avoiding heavy system-wide scans of disks/networks
                        sys.refresh_processes();
                        sys.refresh_cpu_usage();
                        
                        let mut total_cpu = 0.0;
                        let mut total_mem = 0;
                        
                        // Sum usage for main process and its children
                        let core_count = sys.cpus().len() as f32;
                        if let Some(main_p) = sys.process(pid) {
                            total_cpu += main_p.cpu_usage();
                            
                            // On Linux, use PSS for accuracy, otherwise fallback to RSS
                            let main_mem = get_process_pss(pid);
                            total_mem = if main_mem > 0 { main_mem } else { main_p.memory() };
                            
                            for (p_pid, process) in sys.processes() {
                                let name = process.name().to_lowercase();
                                let is_webview = name.contains("webkit") || name.contains("web content");
                                
                                if *p_pid != pid && is_webview && process.parent() == Some(pid) {
                                    total_cpu += process.cpu_usage();
                                    
                                    let child_mem = get_process_pss(*p_pid);
                                    total_mem += if child_mem > 0 { child_mem } else { process.memory() };
                                }
                            }
                        }
                        
                        // If it's still reporting massive numbers, it's likely KB units
                        // but sysinfo 0.30 claims bytes. We'll stick to bytes for now.

                        // Normalize CPU by core count to get 0-100%
                        let normalized_cpu = if core_count > 0.0 { total_cpu / core_count } else { total_cpu };

                        let _ = handle.emit("app-stats", AppStats {
                            cpu: normalized_cpu,
                            memory: total_mem,
                        });
                        
                        std::thread::sleep(std::time::Duration::from_millis(1000));
                    }
                });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            force_quit,
            get_app_paths,
            get_downloads_dir,
            scan_music_directory,
            get_track_metadata,
            list_playlists,
            create_playlist,
            save_playlist,
            rename_playlist,
            delete_playlist,
            pick_directory,
            get_cover_art,
            save_track_metadata,
            update_discord_rpc,
            clear_discord_rpc,
            set_tray_enabled,
            set_dev_mode,
            hide_window,
            toggle_fullscreen,
            import_files,
            import_playlist,
            harbour_search,
            download_track,
            cancel_download,
            ensure_dependencies,
            update_harbour_dependencies,
            get_dependencies_status,
            fetch_track_metadata,
            update_media_metadata,
            update_media_playback,
            clear_media_controls,
            delete_track,
            fetch_lyrics,
            fetch_image_as_base64,
            minimize_window,
            show_window,
            toggle_maximize_window,
            close_window,
            is_window_maximized,
            set_window_decorations,
            start_window_drag,
            clear_image_cache,
            clean_library_files,
            get_plugins,
            get_plugins_dir,
            install_plugin_from_path,

            delete_plugin,
            show_in_folder,
            is_discord_connected,
            get_stream_url,
            resolve_stream_metadata,
            start_oauth_server,
            fetch_spotify_playlist,
            import_spotify_playlist,
            get_system_audio_devices,
            set_system_audio_device,
            open_sound_settings,
        ])
        .on_window_event(|window, event| {
            match event {
                tauri::WindowEvent::Resized(_) 
                | tauri::WindowEvent::Moved(_) 
                | tauri::WindowEvent::Focused(_) 
                | tauri::WindowEvent::ScaleFactorChanged { .. } => {
                    static LAST_FULLSCREEN: AtomicBool = AtomicBool::new(false);
                    static LAST_MAXIMIZED: AtomicBool = AtomicBool::new(true);

                    let is_full = window.is_fullscreen().unwrap_or(false);
                    if LAST_FULLSCREEN.swap(is_full, Ordering::Relaxed) != is_full {
                        let _ = window.emit("fullscreen-changed", is_full);
                    }
                    let is_max = window.is_maximized().unwrap_or(false);
                    if LAST_MAXIMIZED.swap(is_max, Ordering::Relaxed) != is_max {
                        let _ = window.emit("maximized-changed", is_max);
                    }
                }
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let app_state = window.state::<AppState>();
                    if app_state.tray_enabled.load(Ordering::Relaxed) {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect(&format!("error while running Mewsic v{}", env!("CARGO_PKG_VERSION")));
}
