use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

pub fn resolve_data_dir() -> PathBuf {
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local_app).join("BadgesTracker");
        let _ = fs::create_dir_all(&p);
        return p;
    }
    let cwd_data = PathBuf::from("data");
    let _ = fs::create_dir_all(&cwd_data);
    cwd_data
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TargetBadge {
    pub post_id: i64,
    pub title: String,
    pub kind: String,
    pub keywords: Vec<String>,
    pub required_minutes: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamerConfig {
    pub login: String,
    pub display_name: String,
    pub avatar_url: String,
    pub farm_points: bool,
    pub farm_streaks: bool,
    pub farm_local_badges: bool,
}

impl Default for StreamerConfig {
    fn default() -> Self {
        Self {
            login: String::new(),
            display_name: String::new(),
            avatar_url: String::new(),
            farm_points: true,
            farm_streaks: true,
            farm_local_badges: false,
        }
    }
}

fn default_notify_mode() -> String {
    "all".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountSettings {
    pub auto_farm_badges: bool,
    pub auto_farm_game_drops: bool,
    pub auto_claim_drops: bool,
    pub auto_claim_points: bool,
    pub auto_watch_streaks: bool,
    pub auto_badge_rotate: bool,
    pub badge_rotate_minutes: u32,
    pub auto_pokemon_evo: bool,
    pub pokemon_badge_set_id: Option<String>,
    pub pokemon_last_day: Option<String>,
    pub pokemon_today_minutes: u32,
    pub daily_completed_campaigns: HashMap<String, String>,
    pub ignored_campaigns: Vec<String>,
    pub target_badges: Vec<TargetBadge>,
    pub target_game_drops: Vec<String>,
    pub priority_channels: Vec<String>,
    pub local_badge_channels: Vec<String>,
    pub streak_channels: Vec<String>,
    pub streamers: Vec<StreamerConfig>,
    pub excluded_games: Vec<String>,
    pub notify_claims: bool,
    pub notify_switches: bool,
    #[serde(default = "default_notify_mode")]
    pub notify_mode: String,
    pub auto_start: bool,
}

impl Default for AccountSettings {
    fn default() -> Self {
        Self {
            auto_farm_badges: true,
            auto_farm_game_drops: true,
            auto_claim_drops: true,
            auto_claim_points: true,
            auto_watch_streaks: true,
            auto_badge_rotate: false,
            badge_rotate_minutes: 15,
            auto_pokemon_evo: false,
            pokemon_badge_set_id: None,
            pokemon_last_day: None,
            pokemon_today_minutes: 0,
            daily_completed_campaigns: HashMap::new(),
            ignored_campaigns: Vec::new(),
            target_badges: Vec::new(),
            target_game_drops: Vec::new(),
            priority_channels: Vec::new(),
            local_badge_channels: Vec::new(),
            streak_channels: Vec::new(),
            streamers: Vec::new(),
            excluded_games: Vec::new(),
            notify_claims: true,
            notify_switches: true,
            notify_mode: "all".to_string(),
            auto_start: false,
        }
    }
}

impl AccountSettings {
    pub fn sync_streamer_lists(&mut self) {
        self.priority_channels = self.streamers.iter().filter(|s| s.farm_points).map(|s| s.login.clone()).collect();
        self.streak_channels = self.streamers.iter().filter(|s| s.farm_streaks).map(|s| s.login.clone()).collect();
        self.local_badge_channels = self.streamers.iter().filter(|s| s.farm_local_badges).map(|s| s.login.clone()).collect();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AccountStats {
    pub minutes_sent: u64,
    pub drops_claimed: u64,
    pub points_claimed: u64,
    pub streaks_extended: u64,
    pub badges_rotated: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct StreakRecord {
    pub currently_online: bool,
    pub last_offline_ts: f64,
    pub last_broadcast_id: Option<String>,
    pub watched_minutes: u32,
    pub streak_done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TwitchAccount {
    pub user_id: String,
    pub login: String,
    pub display_name: String,
    #[serde(default)]
    pub profile_image_url: String,
    #[serde(default, with = "crate::dpapi::opt_string")]
    pub access_token: Option<String>,
    #[serde(default, with = "crate::dpapi::opt_string")]
    pub refresh_token: Option<String>,
    pub device_id: String,
    pub settings: AccountSettings,
    pub stats: AccountStats,
    pub streak_state: HashMap<String, StreakRecord>,
    pub owned_badges_cache: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedState {
    pub owner_id: Option<i64>,
    pub device_id: String,
    pub active_account_id: Option<String>,
    pub pc_auto_start: bool,
    pub close_to_tray: bool,
    pub launch_with_windows: bool,
    pub ui_theme: String,
    pub seen_drop_ids: Vec<String>,
    pub seen_feed_ids: Vec<i64>,
    pub accounts: HashMap<String, TwitchAccount>,
    pub logs: Vec<String>,
    pub minute_history: Vec<u32>,
    pub known_game_drops: Vec<crate::twitch::GameDropsGroup>,
    pub lifetime_stats: AccountStats,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            owner_id: None,
            device_id: format!("{:032x}", rand::random::<u128>()),
            active_account_id: None,
            pc_auto_start: true,
            close_to_tray: true,
            launch_with_windows: false,
            ui_theme: "obsidian".to_string(),
            seen_drop_ids: Vec::new(),
            seen_feed_ids: Vec::new(),
            accounts: HashMap::new(),
            logs: Vec::new(),
            minute_history: vec![0; 12],
            known_game_drops: Vec::new(),
            lifetime_stats: AccountStats::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DropProgressLive {
    pub name: String,
    pub current: u32,
    pub required: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveTarget {
    pub channel_id: String,
    pub channel_login: String,
    pub channel_display: String,
    pub game_name: String,
    pub game_id: String,
    pub broadcast_id: String,
    pub viewer_count: u64,
    pub role: String,
    pub reason: String,
    pub campaign_id: Option<String>,
    pub campaign_name: Option<String>,
    pub started_at: i64,
    pub drop_progress: Option<DropProgressLive>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MinerRuntime {
    pub running: bool,
    pub state_label: String,
    pub last_heartbeat_at: Option<String>,
    pub last_heartbeat_ok: bool,
    pub watching: Vec<LiveTarget>,
    pub notifications: Vec<String>,
    pub unread_notifications: u32,
    pub claimed_toasts: Vec<String>,
    pub no_stream_keys: Vec<String>,
}

pub struct AppStore {
    pub data_dir: PathBuf,
    pub state_path: PathBuf,
    pub data: PersistedState,
    pub runtime: MinerRuntime,
}

impl AppStore {
    pub fn load() -> Self {
        let data_dir = resolve_data_dir();
        let _ = fs::create_dir_all(&data_dir);
        let state_path = data_dir.join("state.json");
        let data = if state_path.exists() {
            match fs::read_to_string(&state_path) {
                Ok(raw) => serde_json::from_str::<PersistedState>(&raw).unwrap_or_default(),
                Err(_) => PersistedState::default(),
            }
        } else {
            PersistedState::default()
        };
        let mut store = Self {
            data_dir,
            state_path,
            data,
            runtime: MinerRuntime {
                running: false,
                state_label: "Остановлен".to_string(),
                last_heartbeat_at: None,
                last_heartbeat_ok: true,
                watching: Vec::new(),
                notifications: Vec::new(),
                unread_notifications: 0,
                claimed_toasts: Vec::new(),
                no_stream_keys: Vec::new(),
            },
        };
        if store.data.minute_history.len() < 12 {
            store.data.minute_history.resize(12, 0);
        }
        store.save();
        store
    }

    pub fn save(&self) {
        let _ = fs::create_dir_all(&self.data_dir);
        if let Ok(json) = serde_json::to_string_pretty(&self.data) {
            let tmp = self.state_path.with_extension("tmp");
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, &self.state_path);
            }
        }
    }

    pub fn active_account(&self) -> Option<&TwitchAccount> {
        let id = self.data.active_account_id.as_ref()?;
        self.data.accounts.get(id)
    }

    pub fn active_account_mut(&mut self) -> Option<&mut TwitchAccount> {
        let id = self.data.active_account_id.clone()?;
        self.data.accounts.get_mut(&id)
    }

    pub fn add_log(&mut self, msg: impl AsRef<str>) {
        let ts = Local::now().format("%H:%M:%S");
        self.data.logs.push(format!("[{}] {}", ts, msg.as_ref()));
        if self.data.logs.len() > 80 {
            let keep = self.data.logs.len() - 80;
            self.data.logs.drain(0..keep);
        }
        self.save();
    }

    pub fn push_notification(&mut self, title: impl AsRef<str>) {
        self.runtime.notifications.insert(0, title.as_ref().to_string());
        if self.runtime.notifications.len() > 25 {
            self.runtime.notifications.truncate(25);
        }
        self.runtime.unread_notifications = self.runtime.unread_notifications.saturating_add(1);
    }
}

pub type SharedStore = Arc<RwLock<AppStore>>;
