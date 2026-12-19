pub mod dpapi;
pub mod feed;
pub mod miner;
pub mod state;
pub mod twitch;

use feed::{fetch_free_badge_posts, is_post_owned, BadgePost};
use miner::MinerController;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use state::{
    AccountSettings, AccountStats, AppStore, MinerRuntime, SharedStore, TargetBadge, TwitchAccount,
};
use std::collections::HashSet;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tokio::sync::RwLock;
use twitch::{group_drops_by_game, ChatBadgeInfo, DeviceAuthStart, GameDropsGroup, TwitchClient};

pub type BadgesCache = Arc<RwLock<Option<(std::time::Instant, Vec<BadgePost>)>>>;
pub type DropsCache = Arc<RwLock<Option<(std::time::Instant, String, Vec<GameDropsGroup>)>>>;

pub struct AppCtx {
    pub store: SharedStore,
    pub miner: MinerController,
    pub http: reqwest::Client,
    pub badges_cache: BadgesCache,
    pub drops_cache: DropsCache,
}

fn is_drop_expired(end_raw: &str, now_utc: chrono::DateTime<chrono::Utc>) -> bool {
    if end_raw.trim().is_empty() {
        return false;
    }
    chrono::DateTime::parse_from_rfc3339(end_raw.trim())
        .map(|dt| dt.with_timezone(&chrono::Utc) <= now_utc)
        .unwrap_or(false)
}

fn merge_active_game_drops(known: &mut Vec<GameDropsGroup>, fresh: Vec<GameDropsGroup>) -> bool {
    let now_utc = chrono::Utc::now();
    let before_len = known.len();
    known.retain(|g| !is_drop_expired(&g.end_raw, now_utc));
    let mut changed = known.len() != before_len;

    for g in fresh {
        if is_drop_expired(&g.end_raw, now_utc) {
            continue;
        }
        if let Some(pos) = known.iter().position(|e| e.key == g.key) {
            known[pos] = g;
        } else {
            known.push(g);
        }
        changed = true;
    }

    known.sort_by(|a, b| {
        (
            !a.is_free,
            a.all_claimed,
            if a.end_raw.is_empty() { "9999".to_string() } else { a.end_raw.clone() },
        )
            .cmp(&(
                !b.is_free,
                b.all_claimed,
                if b.end_raw.is_empty() { "9999".to_string() } else { b.end_raw.clone() },
            ))
    });
    changed
}

impl AppCtx {
    pub fn spawn_prefetch(self: &Arc<Self>) {
        let c0 = self.clone();
        tokio::spawn(async move {
            // Seed drops cache immediately from persisted known_game_drops (pruning expired)
            let seeded = {
                let mut s = c0.store.write().await;
                let now_utc = chrono::Utc::now();
                let before = s.data.known_game_drops.len();
                s.data.known_game_drops.retain(|g| !is_drop_expired(&g.end_raw, now_utc));
                if s.data.known_game_drops.len() != before {
                    s.save();
                }
                s.data.known_game_drops.clone()
            };
            if !seeded.is_empty() {
                *c0.drops_cache.write().await = Some((std::time::Instant::now(), "games".to_string(), seeded));
            }
        });
        let c1 = self.clone();
        tokio::spawn(async move {
            let _ = svc_get_badges_feed(&c1, false).await;
        });
        let c2 = self.clone();
        tokio::spawn(async move {
            loop {
                let _ = svc_get_drops_grouped(&c2, "games", true).await;
                tokio::time::sleep(std::time::Duration::from_secs(180)).await;
            }
        });
    }
}

#[derive(Serialize)]
pub struct TwitchAccountSummary {
    pub user_id: String,
    pub login: String,
    pub display_name: String,
    pub active: bool,
}

#[derive(Serialize)]
pub struct AppSnapshot {
    pub active_account: Option<TwitchAccountPublic>,
    pub accounts: Vec<TwitchAccountSummary>,
    pub runtime: MinerRuntime,
    pub pc_auto_start: bool,
    pub close_to_tray: bool,
    pub launch_with_windows: bool,
    pub ui_theme: String,
    pub logs: Vec<String>,
    pub minute_history: Vec<u32>,
    pub ram_mb: u64,
    pub lifetime_stats: AccountStats,
}

#[derive(Serialize)]
pub struct TwitchAccountPublic {
    pub user_id: String,
    pub login: String,
    pub display_name: String,
    pub profile_image_url: String,
    pub settings: AccountSettings,
    pub stats: AccountStats,
    pub owned_badges_count: usize,
}

pub const APP_VERSION: &str = "2.0.1";
// Set your GitHub repository slug here before publishing (e.g. "username/BadgesTracker"):
pub const GITHUB_REPO: &str = "WhyZonda/Badges-Tracker";

#[derive(Serialize)]
pub struct UpdateCheckRes {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_url: String,
}

#[derive(Serialize)]
pub struct ChatBadgesRes {
    pub selected: Option<ChatBadgeInfo>,
    pub available: Vec<ChatBadgeInfo>,
}

#[derive(Deserialize)]
pub struct SettingsPatch {
    pub pc_auto_start: Option<bool>,
    pub close_to_tray: Option<bool>,
    pub launch_with_windows: Option<bool>,
    pub ui_theme: Option<String>,
    pub notify_claims: Option<bool>,
    pub notify_mode: Option<String>,
    pub auto_farm_badges: Option<bool>,
    pub auto_farm_game_drops: Option<bool>,
    pub auto_claim_drops: Option<bool>,
    pub auto_claim_points: Option<bool>,
    pub auto_watch_streaks: Option<bool>,
    pub auto_pokemon_evo: Option<bool>,
    pub auto_badge_rotate: Option<bool>,
}

#[cfg(target_os = "windows")]
fn current_ram_mb() -> u64 {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct PMC {
        cb: u32,
        page_fault: u32,
        peak_ws: usize,
        ws: usize,
        q_peak_paged: usize,
        q_paged: usize,
        q_peak_nonpaged: usize,
        q_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(process: *mut std::ffi::c_void, ppsmemCounters: *mut PMC, cb: u32) -> i32;
    }
    unsafe {
        let mut pmc = std::mem::zeroed::<PMC>();
        pmc.cb = std::mem::size_of::<PMC>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
            return (pmc.ws / (1024 * 1024)).max(1) as u64;
        }
    }
    0
}

#[cfg(not(target_os = "windows"))]
fn current_ram_mb() -> u64 { 0 }

pub async fn svc_logout_twitch(ctx: &AppCtx) -> Result<(), String> {
    ctx.miner.stop().await;
    let tokens_to_revoke = {
        let s = ctx.store.read().await;
        s.active_account().map(|a| {
            (
                a.access_token.clone(),
                a.refresh_token.clone(),
                if a.device_id.is_empty() { s.data.device_id.clone() } else { a.device_id.clone() },
            )
        })
    };
    if let Some((access_opt, refresh_opt, dev)) = tokens_to_revoke {
        let client = TwitchClient::new(ctx.http.clone(), None, dev);
        if let Some(tok) = access_opt {
            client.revoke_token(&tok).await;
        }
        if let Some(rtok) = refresh_opt {
            client.revoke_token(&rtok).await;
        }
    }
    {
        let mut s = ctx.store.write().await;
        if let Some(uid) = s.data.active_account_id.take() {
            s.data.accounts.remove(&uid);
        }
        s.save();
    }
    *ctx.badges_cache.write().await = None;
    *ctx.drops_cache.write().await = None;
    Ok(())
}

pub async fn svc_get_snapshot(ctx: &AppCtx) -> Result<AppSnapshot, String> {
    let missing_avatar = {
        let s = ctx.store.read().await;
        s.active_account().and_then(|a| {
            if a.profile_image_url.is_empty() {
                a.access_token.clone().map(|tok| (a.user_id.clone(), a.login.clone(), tok, if a.device_id.is_empty() { s.data.device_id.clone() } else { a.device_id.clone() }))
            } else {
                None
            }
        })
    };
    if let Some((uid, login, tok, dev)) = missing_avatar {
        let client = TwitchClient::new(ctx.http.clone(), Some(tok), dev);
        if let Some((disp, avatar)) = client.get_user_profile(&login).await {
            let mut s = ctx.store.write().await;
            if let Some(a) = s.data.accounts.get_mut(&uid) {
                if !disp.is_empty() { a.display_name = disp; }
                a.profile_image_url = avatar;
            }
            s.save();
        }
    }

    let s = ctx.store.read().await;
    let active_id = s.data.active_account_id.clone();
    let active_account = s.active_account().map(|a| TwitchAccountPublic {
        user_id: a.user_id.clone(),
        login: a.login.clone(),
        display_name: a.display_name.clone(),
        profile_image_url: a.profile_image_url.clone(),
        settings: a.settings.clone(),
        stats: a.stats.clone(),
        owned_badges_count: a.owned_badges_cache.len(),
    });
    let accounts = s
        .data
        .accounts
        .values()
        .map(|a| TwitchAccountSummary {
            user_id: a.user_id.clone(),
            login: a.login.clone(),
            display_name: a.display_name.clone(),
            active: active_id.as_deref() == Some(a.user_id.as_str()),
        })
        .collect();

    Ok(AppSnapshot {
        active_account,
        accounts,
        runtime: s.runtime.clone(),
        pc_auto_start: s.data.pc_auto_start,
        close_to_tray: s.data.close_to_tray,
        launch_with_windows: s.data.launch_with_windows,
        ui_theme: if s.data.ui_theme.is_empty() { "obsidian".to_string() } else { s.data.ui_theme.clone() },
        logs: s.data.logs.iter().rev().take(20).cloned().collect(),
        minute_history: s.data.minute_history.clone(),
        ram_mb: current_ram_mb(),
        lifetime_stats: s.data.lifetime_stats.clone(),
    })
}

pub async fn svc_skip_current_drop(ctx: &AppCtx) -> Result<(), String> {
    {
        let mut s = ctx.store.write().await;
        let cid = s.runtime.watching.iter().find_map(|t| t.campaign_id.clone());
        if let Some(cid_val) = cid {
            if let Some(acc) = s.active_account_mut() {
                if !acc.settings.ignored_campaigns.contains(&cid_val) {
                    acc.settings.ignored_campaigns.push(cid_val.clone());
                }
            }
            s.runtime.watching.retain(|t| t.campaign_id.as_deref() != Some(cid_val.as_str()));
            s.add_log(format!("Дропс пропущен: {}", cid_val));
        }
    }
    ctx.miner.wakeup.notify_waiters();
    Ok(())
}

pub async fn svc_get_badges_feed(ctx: &AppCtx, force: bool) -> Result<Vec<BadgePost>, String> {
    if !force {
        if let Some((ts, ref cached)) = *ctx.badges_cache.read().await {
            if ts.elapsed() < std::time::Duration::from_secs(180) && !cached.is_empty() {
                return Ok(cached.clone());
            }
        }
    }

    let client_opt = {
        let s = ctx.store.read().await;
        s.active_account().and_then(|a| {
            a.access_token.clone().map(|tok| {
                let dev = if a.device_id.is_empty() { s.data.device_id.clone() } else { a.device_id.clone() };
                TwitchClient::new(ctx.http.clone(), Some(tok), dev)
            })
        })
    };

    // Fetch Telegram badge feed + Twitch owned badges IN PARALLEL
    let feed_fut = fetch_free_badge_posts(&ctx.http);
    let owned_fut = async {
        if let Some(client) = client_opt {
            client.get_owned_badge_tokens().await.ok()
        } else {
            None
        }
    };
    let (posts_res, owned_opt) = tokio::join!(feed_fut, owned_fut);
    let mut posts = posts_res?;
    let mut owned_set: HashSet<String> = HashSet::new();

    if let Some(toks) = owned_opt {
        owned_set = toks;
        let mut s = ctx.store.write().await;
        if let Some(a) = s.active_account_mut() {
            let mut sorted: Vec<String> = owned_set.iter().cloned().collect();
            sorted.sort();
            a.owned_badges_cache = sorted;
            s.save();
        }
    }
    if owned_set.is_empty() {
        let s = ctx.store.read().await;
        if let Some(a) = s.active_account() {
            owned_set = a.owned_badges_cache.iter().cloned().collect();
        }
    }

    for p in &mut posts {
        for ic in &mut p.badge_icons {
            ic.owned = crate::feed::is_icon_owned(&ic.name, &owned_set);
        }
        p.owned = is_post_owned(p, &owned_set);
    }

    let req_map: std::collections::HashMap<i64, u32> = posts
        .iter()
        .filter(|p| p.required_minutes > 0)
        .map(|p| (p.post_id, p.required_minutes))
        .collect();
    let owned_ids: HashSet<i64> = posts.iter().filter(|p| p.owned).map(|p| p.post_id).collect();
    {
        let mut s = ctx.store.write().await;
        let mut dirty = false;
        if let Some(a) = s.active_account_mut() {
            for t in &mut a.settings.target_badges {
                if let Some(&rm) = req_map.get(&t.post_id) {
                    if t.required_minutes != rm {
                        t.required_minutes = rm;
                        dirty = true;
                    }
                }
            }
            if !owned_ids.is_empty() {
                let before = a.settings.target_badges.len();
                a.settings.target_badges.retain(|t| !owned_ids.contains(&t.post_id));
                if a.settings.target_badges.len() != before {
                    dirty = true;
                }
            }
        }
        let (notify_claims, notify_mode) = s
            .active_account()
            .map(|a| (a.settings.notify_claims, a.settings.notify_mode.clone()))
            .unwrap_or((true, "all".into()));
        let first_seed = s.data.seen_feed_ids.is_empty();
        for p in &posts {
            if !s.data.seen_feed_ids.contains(&p.post_id) {
                s.data.seen_feed_ids.push(p.post_id);
                dirty = true;
                if !first_seed && notify_claims && notify_mode != "off" {
                    s.push_notification(format!("Новый значок Twitch: {}", p.title));
                }
            }
        }
        if dirty {
            s.save();
        }
    }

    *ctx.badges_cache.write().await = Some((std::time::Instant::now(), posts.clone()));
    Ok(posts)
}

pub async fn svc_start_miner(ctx: &AppCtx) -> Result<(), String> {
    let has_selection = {
        let s = ctx.store.read().await;
        let Some(acc) = s.active_account() else {
            return Err("Сначала подключи аккаунт Twitch".into());
        };
        !acc.settings.target_badges.is_empty()
            || !acc.settings.target_game_drops.is_empty()
            || acc.settings.auto_pokemon_evo
    };
    if !has_selection {
        return Err("Сначала выберите дропс".into());
    }
    ctx.miner.start().await;
    Ok(())
}

pub async fn svc_toggle_target_badge(ctx: &AppCtx, badge: TargetBadge) -> Result<(), String> {
    let mut should_start = false;
    let mut should_stop = false;
    {
        let mut s = ctx.store.write().await;
        let Some(acc) = s.active_account_mut() else {
            return Err("Сначала подключи аккаунт Twitch".into());
        };
        let mut removed_first = false;
        if let Some(idx) = acc.settings.target_badges.iter().position(|t| t.post_id == badge.post_id) {
            acc.settings.target_badges.remove(idx);
            removed_first = idx == 0;
            if acc.settings.target_badges.is_empty() && acc.settings.target_game_drops.is_empty() && !acc.settings.auto_pokemon_evo {
                should_stop = true;
            }
        } else {
            acc.settings.auto_farm_badges = true;
            acc.settings.target_badges.push(badge);
            should_start = true;
        }
        if removed_first {
            s.runtime.watching.clear();
            s.runtime.state_label = "Переключение цели…".into();
        }
        s.save();
    }
    if should_start {
        ctx.miner.start().await;
        ctx.miner.replan_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        ctx.miner.wakeup.notify_waiters();
    } else if should_stop {
        ctx.miner.stop().await;
    } else {
        ctx.miner.replan_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        ctx.miner.wakeup.notify_waiters();
    }
    Ok(())
}

pub async fn svc_clear_target_badges(ctx: &AppCtx) -> Result<(), String> {
    let mut should_stop = false;
    {
        let mut s = ctx.store.write().await;
        if let Some(acc) = s.active_account_mut() {
            acc.settings.target_badges.clear();
            if acc.settings.target_game_drops.is_empty() && !acc.settings.auto_pokemon_evo {
                should_stop = true;
            }
        }
        s.runtime.watching.clear();
        s.runtime.state_label = "Переключение цели…".into();
        s.save();
    }
    if should_stop {
        ctx.miner.stop().await;
    } else {
        ctx.miner.replan_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        ctx.miner.wakeup.notify_waiters();
    }
    Ok(())
}

pub async fn svc_get_drops_grouped(ctx: &AppCtx, filter: &str, force: bool) -> Result<Vec<GameDropsGroup>, String> {
    if !force {
        if let Some((ts, ref cached_flt, ref cached)) = *ctx.drops_cache.read().await {
            if cached_flt == filter && ts.elapsed() < std::time::Duration::from_secs(120) && !cached.is_empty() {
                return Ok(cached.clone());
            }
        }
    }
    let (client, extra, ignored) = {
        let s = ctx.store.read().await;
        let Some(acc) = s.active_account() else {
            return Err("Подключи Twitch-аккаунт для загрузки дропсов".into());
        };
        let tok = acc.access_token.clone().ok_or_else(|| "Нет токена Twitch".to_string())?;
        let dev = if acc.device_id.is_empty() { s.data.device_id.clone() } else { acc.device_id.clone() };
        let ex: Vec<String> = acc.settings.priority_channels.iter().chain(acc.settings.streak_channels.iter()).cloned().collect();
        (TwitchClient::new(ctx.http.clone(), Some(tok), dev), ex, acc.settings.ignored_campaigns.clone())
    };
    let (drops, mut rewards, inventory) = client
        .discover_all_campaigns(&extra)
        .await
        .map_err(|e| e.to_string())?;
    if let Ok(rich) = client.get_reward_campaigns_rich().await {
        if !rich.is_empty() {
            rewards = rich;
        }
    }
    let list = group_drops_by_game(&drops, &rewards, &inventory, &ignored, filter);
    let final_list = if filter == "games" {
        let mut s = ctx.store.write().await;
        let dirty = merge_active_game_drops(&mut s.data.known_game_drops, list);
        if dirty {
            s.save();
        }
        s.data.known_game_drops.clone()
    } else {
        list
    };
    *ctx.drops_cache.write().await = Some((std::time::Instant::now(), filter.to_string(), final_list.clone()));
    Ok(final_list)
}

pub async fn svc_start_game_drop(ctx: &AppCtx, game_name: &str) -> Result<(), String> {
    let gname = game_name.trim().to_string();
    if gname.is_empty() {
        return Err("Не выбрана игра".into());
    }
    let mut should_start = false;
    let mut should_stop = false;
    {
        let mut s = ctx.store.write().await;
        let acc = s.active_account_mut().ok_or_else(|| "Нет активного аккаунта Twitch".to_string())?;
        let gn_low = gname.to_lowercase();
        if let Some(idx) = acc.settings.target_game_drops.iter().position(|g| g.to_lowercase() == gn_low) {
            acc.settings.target_game_drops.remove(idx);
            if acc.settings.target_badges.is_empty() && acc.settings.target_game_drops.is_empty() && !acc.settings.auto_pokemon_evo {
                should_stop = true;
            }
        } else {
            acc.settings.target_game_drops.push(gname.clone());
            acc.settings.auto_farm_game_drops = true;
            should_start = true;
        }
        s.save();
    }
    if should_start {
        ctx.miner.start().await;
        ctx.miner.replan_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        ctx.miner.wakeup.notify_waiters();
    } else if should_stop {
        ctx.miner.stop().await;
    } else {
        ctx.miner.replan_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        ctx.miner.wakeup.notify_waiters();
    }
    Ok(())
}

pub async fn svc_remove_queue_item(ctx: &AppCtx, kind: &str, id: &str) -> Result<(), String> {
    let mut should_stop = false;
    {
        let mut s = ctx.store.write().await;
        let Some(acc) = s.active_account_mut() else { return Ok(()); };
        match kind {
            "badge" => {
                if let Ok(pid) = id.parse::<i64>() {
                    acc.settings.target_badges.retain(|b| b.post_id != pid);
                }
            }
            "game" => {
                let low = id.to_lowercase();
                acc.settings.target_game_drops.retain(|g| g.to_lowercase() != low);
            }
            "pokemon" => {
                acc.settings.auto_pokemon_evo = false;
                acc.settings.target_badges.retain(|b| b.kind != "pokemon");
            }
            "all" => {
                acc.settings.target_badges.clear();
                acc.settings.target_game_drops.clear();
                acc.settings.auto_pokemon_evo = false;
            }
            _ => {}
        }
        if acc.settings.target_badges.is_empty() && acc.settings.target_game_drops.is_empty() && !acc.settings.auto_pokemon_evo {
            should_stop = true;
        }
        s.runtime.watching.clear();
        s.runtime.state_label = "Переключение цели…".into();
        s.save();
    }
    if should_stop {
        ctx.miner.stop().await;
    } else {
        ctx.miner.replan_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        ctx.miner.wakeup.notify_waiters();
    }
    Ok(())
}

pub async fn svc_get_chat_badges(ctx: &AppCtx) -> Result<ChatBadgesRes, String> {
    let client = {
        let s = ctx.store.read().await;
        let acc = s.active_account().ok_or_else(|| "Нет аккаунта Twitch".to_string())?;
        let tok = acc.access_token.clone().ok_or_else(|| "Нет токена".to_string())?;
        let dev = if acc.device_id.is_empty() { s.data.device_id.clone() } else { acc.device_id.clone() };
        TwitchClient::new(ctx.http.clone(), Some(tok), dev)
    };
    let (selected, available) = client.get_chat_badges().await.map_err(|e| e.to_string())?;
    Ok(ChatBadgesRes { selected, available })
}

pub async fn svc_equip_chat_badge(ctx: &AppCtx, set_id: &str, version: &str, title: &str) -> Result<(), String> {
    let client = {
        let s = ctx.store.read().await;
        let acc = s.active_account().ok_or_else(|| "Нет аккаунта Twitch".to_string())?;
        let tok = acc.access_token.clone().ok_or_else(|| "Нет токена".to_string())?;
        let dev = if acc.device_id.is_empty() { s.data.device_id.clone() } else { acc.device_id.clone() };
        TwitchClient::new(ctx.http.clone(), Some(tok), dev)
    };
    client.select_global_badge(set_id, version).await.map_err(|e| e.to_string())?;
    let mut s = ctx.store.write().await;
    s.add_log(format!("Надет чат-значок: {}", title));
    Ok(())
}

pub async fn svc_get_inventory(ctx: &AppCtx) -> Result<Value, String> {
    let client = {
        let s = ctx.store.read().await;
        let acc = s.active_account().ok_or_else(|| "Нет аккаунта Twitch".to_string())?;
        let tok = acc.access_token.clone().ok_or_else(|| "Нет токена".to_string())?;
        let dev = if acc.device_id.is_empty() { s.data.device_id.clone() } else { acc.device_id.clone() };
        TwitchClient::new(ctx.http.clone(), Some(tok), dev)
    };
    client.get_inventory().await.map_err(|e| e.to_string())
}

pub async fn svc_add_streamer(ctx: &AppCtx, kind: &str, input: &str) -> Result<(), String> {
    let clean = input
        .trim()
        .to_lowercase()
        .replace("https://", "")
        .replace("http://", "")
        .replace("www.twitch.tv/", "")
        .replace("twitch.tv/", "")
        .trim_matches(|c: char| c == '/' || c == '@' || c.is_whitespace())
        .split('/')
        .next()
        .unwrap_or("")
        .to_string();
    if clean.is_empty() || clean.contains(' ') {
        return Err("Введи корректный логин или ссылку twitch.tv/...".into());
    }
    let mut s = ctx.store.write().await;
    let acc = s.active_account_mut().ok_or_else(|| "Нет аккаунта Twitch".to_string())?;
    let list = match kind {
        "priority" => &mut acc.settings.priority_channels,
        "streak" => &mut acc.settings.streak_channels,
        "local" => &mut acc.settings.local_badge_channels,
        _ => return Err("Неверный тип списка".into()),
    };
    if !list.contains(&clean) {
        list.push(clean);
        s.save();
    }
    Ok(())
}

pub async fn svc_remove_streamer(ctx: &AppCtx, kind: &str, login: &str) -> Result<(), String> {
    let mut s = ctx.store.write().await;
    if let Some(acc) = s.active_account_mut() {
        let list = match kind {
            "priority" => &mut acc.settings.priority_channels,
            "streak" => &mut acc.settings.streak_channels,
            "local" => &mut acc.settings.local_badge_channels,
            _ => return Err("Неверный тип".into()),
        };
        list.retain(|x| x != login);
        s.save();
    }
    Ok(())
}

pub async fn svc_save_streamer(
    ctx: &AppCtx,
    input: &str,
    farm_points: bool,
    farm_streaks: bool,
    farm_local_badges: bool,
) -> Result<(), String> {
    let clean = input
        .trim()
        .to_lowercase()
        .replace("https://", "")
        .replace("http://", "")
        .replace("www.twitch.tv/", "")
        .replace("twitch.tv/", "")
        .trim_matches(|c: char| c == '/' || c == '@' || c.is_whitespace())
        .split('/')
        .next()
        .unwrap_or("")
        .to_string();
    if clean.is_empty() || clean.contains(' ') {
        return Err("Введи корректный логин или ссылку twitch.tv/...".into());
    }

    let client_opt = {
        let s = ctx.store.read().await;
        s.active_account().and_then(|a| {
            a.access_token.clone().map(|tok| {
                let dev = if a.device_id.is_empty() { s.data.device_id.clone() } else { a.device_id.clone() };
                TwitchClient::new(ctx.http.clone(), Some(tok), dev)
            })
        })
    };
    let (display_name, avatar_url) = if let Some(client) = client_opt {
        client.get_user_profile(&clean).await.unwrap_or_else(|| (clean.clone(), String::new()))
    } else {
        (clean.clone(), String::new())
    };

    {
        let mut s = ctx.store.write().await;
        let acc = s.active_account_mut().ok_or_else(|| "Нет аккаунта Twitch".to_string())?;
        if let Some(existing) = acc.settings.streamers.iter_mut().find(|x| x.login == clean) {
            existing.display_name = display_name;
            if !avatar_url.is_empty() {
                existing.avatar_url = avatar_url;
            }
            existing.farm_points = farm_points;
            existing.farm_streaks = farm_streaks;
            existing.farm_local_badges = farm_local_badges;
        } else {
            acc.settings.streamers.push(state::StreamerConfig {
                login: clean.clone(),
                display_name,
                avatar_url,
                farm_points,
                farm_streaks,
                farm_local_badges,
            });
        }
        acc.settings.sync_streamer_lists();
        s.save();
    }
    ctx.miner.wakeup.notify_waiters();
    Ok(())
}

pub async fn svc_update_streamer(
    ctx: &AppCtx,
    login: &str,
    farm_points: bool,
    farm_streaks: bool,
    farm_local_badges: bool,
) -> Result<(), String> {
    {
        let mut s = ctx.store.write().await;
        let acc = s.active_account_mut().ok_or_else(|| "Нет аккаунта Twitch".to_string())?;
        let key = login.trim().to_lowercase();
        let Some(existing) = acc.settings.streamers.iter_mut().find(|x| x.login == key) else {
            return Err("Стример не найден".into());
        };
        existing.farm_points = farm_points;
        existing.farm_streaks = farm_streaks;
        existing.farm_local_badges = farm_local_badges;
        acc.settings.sync_streamer_lists();
        s.save();
    }
    ctx.miner.wakeup.notify_waiters();
    Ok(())
}

pub async fn svc_delete_streamer(ctx: &AppCtx, login: &str) -> Result<(), String> {
    {
        let mut s = ctx.store.write().await;
        if let Some(acc) = s.active_account_mut() {
            let key = login.trim().to_lowercase();
            acc.settings.streamers.retain(|x| x.login != key);
            acc.settings.sync_streamer_lists();
            s.save();
        }
    }
    ctx.miner.wakeup.notify_waiters();
    Ok(())
}

fn apply_windows_autostart(enabled: bool) {
    #[cfg(target_os = "windows")]
    {
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        const VALUE_NAME: &str = "Badges Tracker";
        if enabled {
            // Prefer Badges Tracker.exe next to workspace/app, else current_exe()
            let exe_path = std::env::current_exe()
                .ok()
                .map(|p| {
                    let s = p.to_string_lossy().to_string();
                    if s.to_lowercase().contains("web_dev") {
                        let root_exe = std::path::PathBuf::from(r"d:\Badges Tracker\Badges Tracker.exe");
                        if root_exe.exists() {
                            return root_exe;
                        }
                    }
                    p
                })
                .unwrap_or_default();
            if !exe_path.as_os_str().is_empty() {
                use std::os::windows::process::CommandExt;
                let cmd_val = format!("\"{}\"", exe_path.display());
                let _ = std::process::Command::new("reg")
                    .args(["add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &cmd_val, "/f"])
                    .creation_flags(0x08000000)
                    .status();
            }
        } else {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("reg")
                .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
                .creation_flags(0x08000000)
                .status();
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = enabled;
}

pub async fn svc_update_settings(ctx: &AppCtx, patch: SettingsPatch) -> Result<(), String> {
    let mut should_start_miner = false;
    let mut should_stop_miner = false;
    {
        let mut s = ctx.store.write().await;
        if let Some(v) = patch.pc_auto_start { s.data.pc_auto_start = v; }
        if let Some(v) = patch.close_to_tray { s.data.close_to_tray = v; }
        if let Some(v) = patch.launch_with_windows {
            s.data.launch_with_windows = v;
            apply_windows_autostart(v);
        }
        if let Some(v) = patch.ui_theme {
            if matches!(v.as_str(), "obsidian" | "midnight" | "oled") {
                s.data.ui_theme = v;
            }
        }
        if let Some(acc) = s.active_account_mut() {
            if let Some(v) = patch.notify_claims { acc.settings.notify_claims = v; }
            if let Some(v) = patch.notify_mode {
                acc.settings.notify_claims = v != "off";
                acc.settings.notify_mode = v;
            }
            if let Some(v) = patch.auto_farm_badges { acc.settings.auto_farm_badges = v; }
            if let Some(v) = patch.auto_farm_game_drops { acc.settings.auto_farm_game_drops = v; }
            if let Some(v) = patch.auto_claim_drops { acc.settings.auto_claim_drops = v; }
            if let Some(v) = patch.auto_claim_points { acc.settings.auto_claim_points = v; }
            if let Some(v) = patch.auto_watch_streaks { acc.settings.auto_watch_streaks = v; }
            if let Some(v) = patch.auto_pokemon_evo {
                let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
                let locked_today = acc.settings.pokemon_last_day.as_deref() == Some(today.as_str());
                if v && locked_today {
                    acc.settings.auto_pokemon_evo = false;
                } else {
                    acc.settings.auto_pokemon_evo = v;
                    if v {
                        should_start_miner = true;
                    } else if acc.settings.target_badges.is_empty() && acc.settings.target_game_drops.is_empty() {
                        should_stop_miner = true;
                    }
                }
            }
            if let Some(v) = patch.auto_badge_rotate { acc.settings.auto_badge_rotate = v; }
        }
        s.save();
    }
    if should_start_miner {
        ctx.miner.start().await;
        ctx.miner.replan_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        ctx.miner.wakeup.notify_waiters();
    } else if should_stop_miner {
        ctx.miner.stop().await;
    }
    Ok(())
}

pub async fn svc_start_twitch_auth(ctx: &AppCtx) -> Result<DeviceAuthStart, String> {
    let (dev, has_acc) = {
        let s = ctx.store.read().await;
        (s.data.device_id.clone(), !s.data.accounts.is_empty())
    };
    if has_acc {
        return Err("Можно подключить только 1 аккаунт Twitch. Сначала выйдите из текущего аккаунта.".into());
    }
    let client = TwitchClient::new(ctx.http.clone(), None, dev);
    client.start_device_auth().await.map_err(|e| e.to_string())
}

pub async fn svc_poll_twitch_auth(ctx: &AppCtx, device_code: &str) -> Result<Option<String>, String> {
    let dev = ctx.store.read().await.data.device_id.clone();
    let client = TwitchClient::new(ctx.http.clone(), None, dev.clone());
    let Some(tok_val) = client.poll_device_token(device_code).await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let access_token = tok_val["access_token"].as_str().unwrap_or("").to_string();
    let refresh_token = tok_val["refresh_token"].as_str().map(|s| s.to_string());
    if access_token.is_empty() {
        return Ok(None);
    }
    let val = client.validate_token(&access_token).await.map_err(|e| e.to_string())?;
    let uid = val["user_id"].as_str().unwrap_or("").to_string();
    let login = val["login"].as_str().unwrap_or("").to_string();
    if uid.is_empty() || login.is_empty() {
        return Err("Не удалось получить данные профиля Twitch".into());
    }

    let auth_client = TwitchClient::new(ctx.http.clone(), Some(access_token.clone()), dev.clone());
    let (disp_name, avatar_url) = auth_client
        .get_user_profile(&login)
        .await
        .unwrap_or_else(|| (login.clone(), String::new()));

    let mut s = ctx.store.write().await;
    if !s.data.accounts.is_empty() && !s.data.accounts.contains_key(&uid) {
        return Err("Можно подключить только 1 аккаунт Twitch. Сначала выйдите из текущего аккаунта.".into());
    }
    let entry = s.data.accounts.entry(uid.clone()).or_insert_with(|| TwitchAccount {
        user_id: uid.clone(),
        login: login.clone(),
        display_name: disp_name.clone(),
        profile_image_url: avatar_url.clone(),
        device_id: dev,
        ..Default::default()
    });
    entry.login = login.clone();
    entry.display_name = disp_name;
    if !avatar_url.is_empty() {
        entry.profile_image_url = avatar_url;
    }
    entry.access_token = Some(access_token);
    entry.refresh_token = refresh_token;
    s.data.active_account_id = Some(uid);
    s.add_log(format!("Подключён аккаунт Twitch: @{}", login));
    s.save();
    drop(s);
    // Clear pre-login caches so owned badges and account drops reload fresh!
    *ctx.badges_cache.write().await = None;
    *ctx.drops_cache.write().await = None;
    Ok(Some(login))
}

pub async fn svc_switch_twitch_account(ctx: &AppCtx, user_id: &str) -> Result<(), String> {
    let mut s = ctx.store.write().await;
    if s.data.accounts.contains_key(user_id) {
        s.data.active_account_id = Some(user_id.to_string());
        s.save();
    }
    drop(s);
    ctx.miner.wakeup.notify_waiters();
    Ok(())
}

fn parse_semver(s: &str) -> (u32, u32, u32) {
    let clean = s.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean.split('.').map(|p| {
        p.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u32>()
            .unwrap_or(0)
    });
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

pub async fn svc_check_github_update(ctx: &AppCtx) -> UpdateCheckRes {
    let latest_web = format!("https://github.com/{}/releases/latest", GITHUB_REPO);
    let fallback = UpdateCheckRes {
        current_version: APP_VERSION.to_string(),
        latest_version: APP_VERSION.to_string(),
        has_update: false,
        release_url: latest_web.clone(),
    };

    // Primary check via GitHub web redirect (no 60 req/hr unauthenticated API rate limit)
    if let Ok(resp) = ctx
        .http
        .get(&latest_web)
        .header("User-Agent", format!("BadgesTracker/{}", APP_VERSION))
        .send()
        .await
    {
        let final_url = resp.url().as_str().to_string();
        if let Some((_, tag_part)) = final_url.split_once("/releases/tag/") {
            let tag = tag_part.split(['?', '#']).next().unwrap_or("").trim();
            if !tag.is_empty() {
                let latest_clean = tag.trim_start_matches(['v', 'V']).to_string();
                let has_update = parse_semver(&latest_clean) > parse_semver(APP_VERSION);
                return UpdateCheckRes {
                    current_version: APP_VERSION.to_string(),
                    latest_version: latest_clean,
                    has_update,
                    release_url: final_url,
                };
            }
        }
    }

    // Fallback to REST API if web redirect did not resolve a tag
    let url = format!("https://api.github.com/repos/{}/releases/latest", GITHUB_REPO);
    let Ok(resp) = ctx
        .http
        .get(&url)
        .header("User-Agent", format!("BadgesTracker/{}", APP_VERSION))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
    else {
        return fallback;
    };
    if !resp.status().is_success() {
        return fallback;
    }
    let Ok(json) = resp.json::<Value>().await else {
        return fallback;
    };
    let tag = json["tag_name"].as_str().unwrap_or("").trim();
    if tag.is_empty() {
        return fallback;
    }
    let latest_clean = tag.trim_start_matches(['v', 'V']).to_string();
    let release_url = json["html_url"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| fallback.release_url.clone());
    let has_update = parse_semver(&latest_clean) > parse_semver(APP_VERSION);
    UpdateCheckRes {
        current_version: APP_VERSION.to_string(),
        latest_version: latest_clean,
        has_update,
        release_url,
    }
}

pub fn is_safe_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return None;
    }
    if parsed.host_str().is_none() {
        return None;
    }
    Some(parsed.to_string())
}

pub fn svc_open_url(url: &str) {
    let Some(safe_url) = is_safe_http_url(url) else {
        return;
    };
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // explorer.exe reliably dispatches HTTPS URLs to the default browser (Chrome/Edge) on the first try
        let res = std::process::Command::new("explorer.exe")
            .arg(&safe_url)
            .creation_flags(0x08000000)
            .spawn();
        if res.is_err() {
            let _ = std::process::Command::new("rundll32")
                .args(["url.dll,FileProtocolHandler", &safe_url])
                .creation_flags(0x08000000)
                .spawn();
        }
    }
}

pub async fn dispatch_http_api(ctx: &AppCtx, cmd: &str, args: Value) -> Result<Value, String> {
    match cmd {
        "logout_twitch" => { svc_logout_twitch(ctx).await?; Ok(json!(null)) }
        "get_snapshot" => Ok(serde_json::to_value(svc_get_snapshot(ctx).await?).map_err(|e| e.to_string())?),
        "start_miner" => { svc_start_miner(ctx).await?; Ok(json!(null)) }
        "stop_miner" => { ctx.miner.stop().await; Ok(json!(null)) }
        "remove_queue_item" => {
            let kind = args["kind"].as_str().unwrap_or("");
            let id = args["id"].as_str().unwrap_or("");
            svc_remove_queue_item(ctx, kind, id).await?;
            Ok(json!(null))
        }
        "mark_notifications_read" => {
            let mut s = ctx.store.write().await;
            s.runtime.unread_notifications = 0;
            Ok(json!(null))
        }
        "dismiss_claim_toast" => {
            let text = args["text"].as_str().unwrap_or("");
            let mut s = ctx.store.write().await;
            if text.is_empty() {
                s.runtime.claimed_toasts.clear();
            } else {
                s.runtime.claimed_toasts.retain(|t| t != text);
            }
            Ok(json!(null))
        }
        "skip_current_drop" => { svc_skip_current_drop(ctx).await?; Ok(json!(null)) }
        "hide_to_tray" => Ok(json!(null)),
        "get_badges_feed" => {
            let force = args["force"].as_bool().unwrap_or(false);
            Ok(serde_json::to_value(svc_get_badges_feed(ctx, force).await?).map_err(|e| e.to_string())?)
        }
        "toggle_target_badge" => {
            let badge: TargetBadge = serde_json::from_value(args["badge"].clone()).map_err(|e| e.to_string())?;
            svc_toggle_target_badge(ctx, badge).await?;
            Ok(json!(null))
        }
        "clear_target_badges" => { svc_clear_target_badges(ctx).await?; Ok(json!(null)) }
        "get_drops_grouped" => {
            let flt = args["filter"].as_str().unwrap_or("games");
            let force = args["force"].as_bool().unwrap_or(false);
            Ok(serde_json::to_value(svc_get_drops_grouped(ctx, flt, force).await?).map_err(|e| e.to_string())?)
        }
        "start_game_drop" => {
            let gname = args["game_name"].as_str().unwrap_or("");
            svc_start_game_drop(ctx, gname).await?;
            Ok(json!(null))
        }
        "get_chat_badges" => Ok(serde_json::to_value(svc_get_chat_badges(ctx).await?).map_err(|e| e.to_string())?),
        "equip_chat_badge" => {
            svc_equip_chat_badge(
                ctx,
                args["setId"].as_str().or_else(|| args["set_id"].as_str()).unwrap_or(""),
                args["version"].as_str().unwrap_or("1"),
                args["title"].as_str().unwrap_or(""),
            ).await?;
            Ok(json!(null))
        }
        "get_inventory" => svc_get_inventory(ctx).await,
        "add_streamer" => {
            svc_add_streamer(ctx, args["kind"].as_str().unwrap_or(""), args["input"].as_str().unwrap_or("")).await?;
            Ok(json!(null))
        }
        "remove_streamer" => {
            svc_remove_streamer(ctx, args["kind"].as_str().unwrap_or(""), args["login"].as_str().unwrap_or("")).await?;
            Ok(json!(null))
        }
        "save_streamer" => {
            svc_save_streamer(
                ctx,
                args["input"].as_str().unwrap_or(""),
                args["farm_points"].as_bool().unwrap_or(true),
                args["farm_streaks"].as_bool().unwrap_or(true),
                args["farm_local_badges"].as_bool().unwrap_or(false),
            ).await?;
            Ok(json!(null))
        }
        "update_streamer" => {
            svc_update_streamer(
                ctx,
                args["login"].as_str().unwrap_or(""),
                args["farm_points"].as_bool().unwrap_or(true),
                args["farm_streaks"].as_bool().unwrap_or(true),
                args["farm_local_badges"].as_bool().unwrap_or(false),
            ).await?;
            Ok(json!(null))
        }
        "delete_streamer" => {
            svc_delete_streamer(ctx, args["login"].as_str().unwrap_or("")).await?;
            Ok(json!(null))
        }
        "update_settings" => {
            let patch: SettingsPatch = serde_json::from_value(args["patch"].clone()).map_err(|e| e.to_string())?;
            svc_update_settings(ctx, patch).await?;
            Ok(json!(null))
        }
        "start_twitch_auth" => Ok(serde_json::to_value(svc_start_twitch_auth(ctx).await?).map_err(|e| e.to_string())?),
        "poll_twitch_auth" => {
            let dc = args["deviceCode"].as_str().or_else(|| args["device_code"].as_str()).unwrap_or("");
            Ok(serde_json::to_value(svc_poll_twitch_auth(ctx, dc).await?).map_err(|e| e.to_string())?)
        }
        "switch_twitch_account" => {
            let uid = args["userId"].as_str().or_else(|| args["user_id"].as_str()).unwrap_or("");
            svc_switch_twitch_account(ctx, uid).await?;
            Ok(json!(null))
        }
        "open_external_url" => {
            svc_open_url(args["url"].as_str().unwrap_or(""));
            Ok(json!(null))
        }
        "check_github_update" => Ok(serde_json::to_value(svc_check_github_update(ctx).await).map_err(|e| e.to_string())?),
        "download_and_apply_update" => {
            let ver = args["version"].as_str().unwrap_or("");
            svc_download_and_apply_update(ctx, ver).await?;
            Ok(json!(true))
        }
        _ => Err(format!("Unknown command: {}", cmd)),
    }
}

#[tauri::command]
async fn logout_twitch(ctx: State<'_, AppCtx>) -> Result<(), String> { svc_logout_twitch(&ctx).await }
#[tauri::command]
async fn get_snapshot(ctx: State<'_, AppCtx>) -> Result<AppSnapshot, String> { svc_get_snapshot(&ctx).await }
#[tauri::command]
async fn start_miner(ctx: State<'_, AppCtx>) -> Result<(), String> { svc_start_miner(&ctx).await }
#[tauri::command]
async fn stop_miner(ctx: State<'_, AppCtx>) -> Result<(), String> { ctx.miner.stop().await; Ok(()) }
#[tauri::command(rename_all = "snake_case")]
async fn remove_queue_item(ctx: State<'_, AppCtx>, kind: String, id: String) -> Result<(), String> { svc_remove_queue_item(&ctx, &kind, &id).await }
#[tauri::command]
async fn mark_notifications_read(ctx: State<'_, AppCtx>) -> Result<(), String> {
    let mut s = ctx.store.write().await;
    s.runtime.unread_notifications = 0;
    Ok(())
}
#[tauri::command]
async fn dismiss_claim_toast(ctx: State<'_, AppCtx>, text: Option<String>) -> Result<(), String> {
    let mut s = ctx.store.write().await;
    if let Some(t) = text {
        s.runtime.claimed_toasts.retain(|x| x != &t);
    } else {
        s.runtime.claimed_toasts.clear();
    }
    Ok(())
}
#[tauri::command]
async fn skip_current_drop(ctx: State<'_, AppCtx>, app: AppHandle) -> Result<(), String> {
    svc_skip_current_drop(&ctx).await?;
    let _ = app.emit("miner:update", ());
    Ok(())
}
#[tauri::command]
async fn hide_to_tray(window: tauri::Window) -> Result<(), String> {
    let _ = window.set_skip_taskbar(true);
    let _ = window.hide();
    Ok(())
}
#[tauri::command]
async fn get_badges_feed(ctx: State<'_, AppCtx>, force: Option<bool>) -> Result<Vec<BadgePost>, String> { svc_get_badges_feed(&ctx, force.unwrap_or(false)).await }
#[tauri::command]
async fn toggle_target_badge(ctx: State<'_, AppCtx>, badge: TargetBadge) -> Result<(), String> { svc_toggle_target_badge(&ctx, badge).await }
#[tauri::command]
async fn clear_target_badges(ctx: State<'_, AppCtx>) -> Result<(), String> { svc_clear_target_badges(&ctx).await }
#[tauri::command]
async fn get_drops_grouped(ctx: State<'_, AppCtx>, filter: String, force: Option<bool>) -> Result<Vec<GameDropsGroup>, String> { svc_get_drops_grouped(&ctx, &filter, force.unwrap_or(false)).await }
#[tauri::command(rename_all = "snake_case")]
async fn start_game_drop(ctx: State<'_, AppCtx>, game_name: String) -> Result<(), String> { svc_start_game_drop(&ctx, &game_name).await }
#[tauri::command]
async fn get_chat_badges(ctx: State<'_, AppCtx>) -> Result<ChatBadgesRes, String> { svc_get_chat_badges(&ctx).await }
#[tauri::command]
async fn equip_chat_badge(ctx: State<'_, AppCtx>, set_id: String, version: String, title: String) -> Result<(), String> { svc_equip_chat_badge(&ctx, &set_id, &version, &title).await }
#[tauri::command]
async fn get_inventory(ctx: State<'_, AppCtx>) -> Result<Value, String> { svc_get_inventory(&ctx).await }
#[tauri::command]
async fn add_streamer(ctx: State<'_, AppCtx>, kind: String, input: String) -> Result<(), String> { svc_add_streamer(&ctx, &kind, &input).await }
#[tauri::command]
async fn remove_streamer(ctx: State<'_, AppCtx>, kind: String, login: String) -> Result<(), String> { svc_remove_streamer(&ctx, &kind, &login).await }
#[tauri::command(rename_all = "snake_case")]
async fn save_streamer(ctx: State<'_, AppCtx>, input: String, farm_points: bool, farm_streaks: bool, farm_local_badges: bool) -> Result<(), String> { svc_save_streamer(&ctx, &input, farm_points, farm_streaks, farm_local_badges).await }
#[tauri::command(rename_all = "snake_case")]
async fn update_streamer(ctx: State<'_, AppCtx>, login: String, farm_points: bool, farm_streaks: bool, farm_local_badges: bool) -> Result<(), String> { svc_update_streamer(&ctx, &login, farm_points, farm_streaks, farm_local_badges).await }
#[tauri::command]
async fn delete_streamer(ctx: State<'_, AppCtx>, login: String) -> Result<(), String> { svc_delete_streamer(&ctx, &login).await }
#[tauri::command]
async fn update_settings(ctx: State<'_, AppCtx>, patch: SettingsPatch) -> Result<(), String> { svc_update_settings(&ctx, patch).await }
#[tauri::command]
async fn start_twitch_auth(ctx: State<'_, AppCtx>) -> Result<DeviceAuthStart, String> { svc_start_twitch_auth(&ctx).await }
#[tauri::command]
async fn poll_twitch_auth(ctx: State<'_, AppCtx>, device_code: String) -> Result<Option<String>, String> { svc_poll_twitch_auth(&ctx, &device_code).await }
#[tauri::command]
async fn switch_twitch_account(ctx: State<'_, AppCtx>, user_id: String) -> Result<(), String> { svc_switch_twitch_account(&ctx, &user_id).await }
#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> { svc_open_url(&url); Ok(()) }
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_sha256_from_sums(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (raw_hash, rest) = match trimmed.split_once(char::is_whitespace) {
            Some((h, r)) => (h, r.trim().trim_start_matches('*')),
            None => (trimmed, ""),
        };
        let clean = raw_hash.trim_start_matches("sha256:").trim_start_matches("SHA256:");
        if !is_valid_sha256_hex(clean) {
            continue;
        }
        if rest.is_empty() {
            return Some(clean.to_ascii_lowercase());
        }
        let n = rest.to_ascii_lowercase();
        if n.contains("badges") && n.ends_with(".exe") {
            return Some(clean.to_ascii_lowercase());
        }
    }
    None
}

async fn fetch_expected_update_sha256(
    client: &reqwest::Client,
    clean_ver: &str,
    asset_name: &str,
) -> Option<String> {
    let sum_urls = [
        format!("https://github.com/{}/releases/download/v{}/SHA256SUMS.txt", GITHUB_REPO, clean_ver),
        format!("https://github.com/{}/releases/download/v{}/{}.sha256", GITHUB_REPO, clean_ver, asset_name),
        format!("https://github.com/{}/releases/download/{}/SHA256SUMS.txt", GITHUB_REPO, clean_ver),
    ];
    for url in sum_urls {
        if let Ok(resp) = client
            .get(&url)
            .header("User-Agent", format!("BadgesTracker/{}", APP_VERSION))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(txt) = resp.text().await {
                    if let Some(h) = parse_sha256_from_sums(&txt) {
                        return Some(h);
                    }
                }
            }
        }
    }
    // Fallback: GitHub Releases API digest field ("sha256:<hex>")
    for tag in [format!("v{}", clean_ver), clean_ver.to_string()] {
        let api_url = format!("https://api.github.com/repos/{}/releases/tags/{}", GITHUB_REPO, tag);
        if let Ok(resp) = client
            .get(&api_url)
            .header("User-Agent", format!("BadgesTracker/{}", APP_VERSION))
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(json) = resp.json::<Value>().await {
                    if let Some(assets) = json["assets"].as_array() {
                        for a in assets {
                            let name = a["name"].as_str().unwrap_or("").to_ascii_lowercase();
                            if name.contains("badges") && name.ends_with(".exe") {
                                if let Some(d) = a["digest"].as_str() {
                                    let h = d.trim_start_matches("sha256:").trim_start_matches("SHA256:");
                                    if is_valid_sha256_hex(h) {
                                        return Some(h.to_ascii_lowercase());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn escape_cmd_percent(s: &str) -> String {
    s.replace('%', "%%")
}

pub async fn svc_download_and_apply_update(_ctx: &AppCtx, version: &str) -> Result<(), String> {
    let clean_ver = version.trim().trim_start_matches(['v', 'V']);
    if clean_ver.is_empty()
        || !clean_ver
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err("Некорректный номер версии обновления".into());
    }
    let candidates = [
        (
            "Badges.Tracker.exe",
            format!("https://github.com/{}/releases/download/v{}/Badges.Tracker.exe", GITHUB_REPO, clean_ver),
        ),
        (
            "Badges.Tracker.exe",
            format!("https://github.com/{}/releases/download/v{}/Badges%20Tracker.exe", GITHUB_REPO, clean_ver),
        ),
        (
            "Badges.Tracker.exe",
            format!("https://github.com/{}/releases/download/{}/Badges.Tracker.exe", GITHUB_REPO, clean_ver),
        ),
        (
            "Badges.Tracker.exe",
            format!("https://github.com/{}/releases/download/{}/Badges%20Tracker.exe", GITHUB_REPO, clean_ver),
        ),
    ];

    let dl_http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;

    let mut exe_data: Option<(&str, Vec<u8>)> = None;
    for (asset_name, url) in candidates {
        if let Ok(resp) = dl_http
            .get(&url)
            .header("User-Agent", format!("BadgesTracker/{}", APP_VERSION))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(bytes) = resp.bytes().await {
                    // Basic sanity check: valid Windows PE ("MZ") and > 1 MB
                    if bytes.len() > 1_000_000 && bytes.starts_with(b"MZ") {
                        exe_data = Some((asset_name, bytes.to_vec()));
                        break;
                    }
                }
            }
        }
    }

    let Some((asset_name, bytes)) = exe_data else {
        return Err("Не удалось скачать файл обновления с GitHub".into());
    };

    // Strict SHA-256 verification before writing or executing the downloaded binary
    let expected_sha256 = fetch_expected_update_sha256(&dl_http, clean_ver, asset_name)
        .await
        .ok_or_else(|| "Не удалось проверить контрольную сумму SHA-256 обновления".to_string())?;
    let actual_sha256 = sha256_hex(&bytes);
    if actual_sha256 != expected_sha256 {
        return Err("Контрольная сумма SHA-256 обновления не совпала — загрузка отклонена".into());
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
        if current_exe.to_string_lossy().to_lowercase().contains("web_dev") {
            return Err("Автообновление доступно только в собранном Badges Tracker.exe".into());
        }
        let nonce = format!("{:016x}", rand::random::<u64>());
        let temp_dir = std::env::temp_dir();
        let same_dir_new = current_exe
            .parent()
            .map(|p| p.join(format!(".BadgesTracker_update_{}.tmp", nonce)));
        let new_exe = match same_dir_new {
            Some(ref p) if std::fs::write(p, &bytes).is_ok() => p.clone(),
            _ => {
                let fallback = temp_dir.join(format!("BadgesTracker_update_{}.exe", nonce));
                std::fs::write(&fallback, &bytes).map_err(|e| e.to_string())?;
                fallback
            }
        };
        let bat_path = temp_dir.join(format!("BadgesTracker_apply_update_{}.cmd", nonce));
        let new_esc = escape_cmd_percent(&new_exe.to_string_lossy());
        let cur_esc = escape_cmd_percent(&current_exe.to_string_lossy());

        let bat = format!(
            "@echo off\r\nchcp 65001 > nul\r\nset /a tries=0\r\n:retry\r\nset /a tries+=1\r\nping 127.0.0.1 -n 2 > nul\r\nmove /Y \"{}\" \"{}\" > nul 2>&1\r\nif not errorlevel 1 goto launch\r\ncopy /Y \"{}\" \"{}\" > nul 2>&1\r\nif not errorlevel 1 goto cleanup\r\nif %tries% LSS 10 goto retry\r\ngoto launch\r\n:cleanup\r\ndel /F /Q \"{}\" > nul 2>&1\r\n:launch\r\nstart \"\" \"{}\"\r\ndel \"%~f0\"\r\n",
            new_esc,
            cur_esc,
            new_esc,
            cur_esc,
            new_esc,
            cur_esc,
        );
        std::fs::write(&bat_path, bat).map_err(|e| e.to_string())?;
        std::process::Command::new("cmd")
            .args(["/C", &bat_path.to_string_lossy()])
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|e| e.to_string())?;

        tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            std::process::exit(0);
        });
    }
    Ok(())
}

#[tauri::command]
async fn check_github_update(ctx: State<'_, AppCtx>) -> Result<UpdateCheckRes, String> { Ok(svc_check_github_update(&ctx).await) }
#[tauri::command]
async fn download_and_apply_update(ctx: State<'_, AppCtx>, version: String) -> Result<(), String> {
    svc_download_and_apply_update(&ctx, &version).await
}

fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_skip_taskbar(false);
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

pub fn run() {
    let store: SharedStore = Arc::new(RwLock::new(AppStore::load()));
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .expect("reqwest client");

    tauri::Builder::default()
        .setup(move |app| {
            let handle = app.handle().clone();
            let miner = MinerController::new(store.clone(), http.clone(), Some(handle.clone()));

            let show_i = MenuItem::with_id(app, "tray_show", "Открыть панель", true, None::<&str>)?;
            let toggle_i = MenuItem::with_id(app, "tray_toggle", "Старт / Стоп фарма", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "tray_quit", "Выход полностью", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_i, &toggle_i, &quit_i])?;

            let icon_bytes = include_bytes!("../icons/32x32.png");
            let tray_img = tauri::image::Image::from_bytes(icon_bytes)?;
            let miner_tray = miner.clone();
            let _tray = TrayIconBuilder::with_id("main_tray")
                .icon(tray_img)
                .tooltip("Badges Tracker — Ожидание")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                    | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .on_menu_event(move |app_h, ev| match ev.id().as_ref() {
                    "tray_show" => show_main_window(app_h),
                    "tray_toggle" => {
                        let m = miner_tray.clone();
                        tauri::async_runtime::spawn(async move {
                            if m.running.load(std::sync::atomic::Ordering::SeqCst) {
                                m.stop().await;
                            } else {
                                m.start().await;
                            }
                        });
                    }
                    "tray_quit" => app_h.exit(0),
                    _ => {}
                })
                .build(app)?;

            let badges_cache: BadgesCache = Arc::new(RwLock::new(None));
            let drops_cache: DropsCache = Arc::new(RwLock::new(None));
            let miner_boot = miner.clone();
            let store_boot = store.clone();
            let http_boot = http.clone();
            let handle_boot = handle.clone();
            let badges_cache_boot = badges_cache.clone();
            let drops_cache_boot = drops_cache.clone();
            tauri::async_runtime::spawn(async move {
                let ctx_boot = Arc::new(AppCtx {
                    store: store_boot.clone(),
                    miner: miner_boot.clone(),
                    http: http_boot.clone(),
                    badges_cache: badges_cache_boot.clone(),
                    drops_cache: drops_cache_boot,
                });
                let should_start = {
                    let s = store_boot.read().await;
                    s.data.pc_auto_start && s.active_account().is_some()
                };
                if should_start {
                    miner_boot.start().await;
                }
                // Warm both caches immediately on startup so opening tabs is instant
                ctx_boot.spawn_prefetch();

                loop {
                    if let Ok(posts) = svc_get_badges_feed(&ctx_boot, true).await {
                        let mut s = store_boot.write().await;
                        let seen: HashSet<i64> = s.data.seen_feed_ids.iter().copied().collect();
                        let seeded = !seen.is_empty();
                        let mut new_titles = Vec::new();
                        for p in &posts {
                            if !seen.contains(&p.post_id) {
                                if seeded { new_titles.push(p.title.clone()); }
                                s.data.seen_feed_ids.push(p.post_id);
                            }
                        }
                        if !new_titles.is_empty() {
                            let msg = format!("Новые значки: {}", new_titles.join(", "));
                            s.add_log(&msg);
                            let notify_on = s
                                .active_account()
                                .map(|a| a.settings.notify_claims && a.settings.notify_mode != "off")
                                .unwrap_or(false);
                            if notify_on {
                                let _ = handle_boot.emit("releases:new", msg);
                            }
                        } else if !seeded && !posts.is_empty() {
                            s.save();
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(300)).await;
                }
            });

            app.manage(AppCtx { store, miner, http, badges_cache, drops_cache });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let ctx = window.app_handle().state::<AppCtx>();
                let close_tray = tauri::async_runtime::block_on(async {
                    ctx.store.read().await.data.close_to_tray
                });
                if close_tray {
                    api.prevent_close();
                    let _ = window.set_skip_taskbar(true);
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            logout_twitch,
            get_snapshot,
            start_miner,
            stop_miner,
            mark_notifications_read,
            remove_queue_item,
            dismiss_claim_toast,
            skip_current_drop,
            hide_to_tray,
            get_badges_feed,
            toggle_target_badge,
            clear_target_badges,
            get_drops_grouped,
            start_game_drop,
            get_chat_badges,
            equip_chat_badge,
            get_inventory,
            add_streamer,
            remove_streamer,
            save_streamer,
            update_streamer,
            delete_streamer,
            update_settings,
            start_twitch_auth,
            poll_twitch_auth,
            switch_twitch_account,
            open_external_url,
            check_github_update,
            download_and_apply_update,
        ])
        .run(tauri::generate_context!())
        .expect("error running Badges Tracker");
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn url_validation_blocks_non_http() {
        assert!(is_safe_http_url("https://github.com/WhyZonda/Badges-Tracker").is_some());
        assert!(is_safe_http_url("http://example.com").is_some());
        assert!(is_safe_http_url("file:///C:/Windows/System32/cmd.exe").is_none());
        assert!(is_safe_http_url("javascript:alert(1)").is_none());
        assert!(is_safe_http_url("C:\\Windows\\notepad.exe").is_none());
        assert!(is_safe_http_url("https://example.com/\r\nfoo").is_none());
    }

    #[test]
    fn sha256_sums_parser() {
        let h = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let sums = format!("# comment\n{}  Badges Tracker.exe\n", h);
        assert_eq!(parse_sha256_from_sums(&sums).as_deref(), Some(h));
        assert_eq!(parse_sha256_from_sums(h).as_deref(), Some(h));
        assert!(parse_sha256_from_sums("not-a-hash  Badges.Tracker.exe").is_none());
    }

    #[test]
    fn cmd_percent_escaped() {
        assert_eq!(escape_cmd_percent(r"C:\Users\%USERNAME%\App"), r"C:\Users\%%USERNAME%%\App");
    }
}
