use chrono::{Local, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;

use crate::state::{DropProgressLive, LiveTarget, SharedStore, TargetBadge};
use crate::twitch::{ClaimOutcome, StreamInfo, TwitchClient, TwitchErr};

fn utc_today() -> String {
    Utc::now().format("%Y-%m-%d").to_string()
}

fn campaign_matches_targets(camp: &Value, targets: &[TargetBadge]) -> bool {
    let mut parts = vec![
        camp["name"].as_str().unwrap_or("").to_string(),
        camp["game"]["name"].as_str().unwrap_or("").to_string(),
    ];
    if let Some(chans) = camp["allow"]["channels"].as_array() {
        for ch in chans {
            if let Some(n) = ch["name"].as_str() { parts.push(n.to_string()); }
            if let Some(d) = ch["displayName"].as_str() { parts.push(d.to_string()); }
        }
    }
    if let Some(drops) = camp["timeBasedDrops"].as_array() {
        for d in drops {
            if let Some(n) = d["name"].as_str() { parts.push(n.to_string()); }
            if let Some(edges) = d["benefitEdges"].as_array() {
                for e in edges {
                    if let Some(bn) = e["benefit"]["name"].as_str() {
                        parts.push(bn.to_string());
                    }
                }
            }
        }
    }
    let hay = parts.join(" ").to_lowercase();
    for t in targets {
        if t.kind == "pokemon" { continue; }
        let kws: Vec<String> = if t.keywords.is_empty() { vec![t.title.clone()] } else { t.keywords.clone() };
        for k in kws {
            let kl = k.trim().to_lowercase();
            if kl.chars().count() >= 3 && hay.contains(&kl) {
                return true;
            }
        }
    }
    false
}

fn is_drop_done(
    d: &Value,
    claimed_ids: &HashSet<String>,
    already_claimed_insts: &HashSet<String>,
    auto_claim: bool,
) -> bool {
    if d["self"]["isClaimed"].as_bool().unwrap_or(false) {
        return true;
    }
    let inst_id = d["self"]["dropInstanceID"].as_str().unwrap_or("");
    if !inst_id.is_empty() && already_claimed_insts.contains(inst_id) {
        return true;
    }
    let req = d["requiredMinutesWatched"].as_u64().unwrap_or(0);
    let cur = d["self"]["currentMinutesWatched"].as_u64().unwrap_or(0);
    if !auto_claim && req > 0 && cur >= req {
        return true;
    }
    let mut ben_ids = Vec::new();
    for e in d["benefitEdges"].as_array().into_iter().flatten() {
        if let Some(id) = e["benefit"]["id"].as_str() {
            ben_ids.push(id);
        }
    }
    !ben_ids.is_empty() && ben_ids.iter().all(|id| claimed_ids.contains(*id))
}

fn is_campaign_finished(
    camp: &Value,
    inventory: &Value,
    ignored: &[String],
    daily_done: &HashMap<String, String>,
    owned_tokens: &HashSet<String>,
    already_claimed_insts: &HashSet<String>,
    auto_claim: bool,
) -> bool {
    let cid = camp["id"].as_str().unwrap_or("");
    if !cid.is_empty() {
        if ignored.iter().any(|x| x == cid) {
            return true;
        }
        if daily_done.get(cid).map(|s| s.as_str()) == Some(utc_today().as_str()) {
            return true;
        }
    }
    let free_list = TwitchClient::free_drops(camp);
    if free_list.is_empty() {
        return true;
    }
    let claimed_ids: HashSet<String> = inventory["gameEventDrops"]
        .as_array()
        .map(|a| a.iter().filter_map(|g| g["id"].as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();

    if let Some(in_prog) = inventory["dropCampaignsInProgress"].as_array() {
        if let Some(inv_c) = in_prog.iter().find(|c| c["id"].as_str() == Some(cid)) {
            let inv_free = TwitchClient::free_drops(inv_c);
            if !inv_free.is_empty()
                && inv_free
                    .iter()
                    .all(|d| is_drop_done(d, &claimed_ids, already_claimed_insts, auto_claim))
            {
                return true;
            }
        }
    }
    let mut ben_ids = Vec::new();
    let mut ben_names = Vec::new();
    for d in free_list {
        for e in d["benefitEdges"].as_array().into_iter().flatten() {
            if let Some(id) = e["benefit"]["id"].as_str() { ben_ids.push(id.to_string()); }
            if let Some(n) = e["benefit"]["name"].as_str() { ben_names.push(n.trim().to_lowercase()); }
        }
    }
    if !ben_ids.is_empty() && ben_ids.iter().all(|id| claimed_ids.contains(id)) {
        return true;
    }
    if !ben_names.is_empty() && ben_names.iter().all(|n| owned_tokens.contains(n)) {
        return true;
    }
    false
}

fn is_badge_campaign_done(
    camp: &Value,
    badge: &TargetBadge,
    inventory: &Value,
    already_claimed_insts: &HashSet<String>,
    auto_claim: bool,
) -> bool {
    let cid = camp["id"].as_str().unwrap_or("");
    let Some(inv_c) = inventory["dropCampaignsInProgress"]
        .as_array()
        .and_then(|a| a.iter().find(|c| c["id"].as_str() == Some(cid)))
    else {
        return false;
    };
    let claimed_ids: HashSet<String> = inventory["gameEventDrops"]
        .as_array()
        .map(|a| a.iter().filter_map(|g| g["id"].as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let drops = TwitchClient::free_drops(inv_c);
    if drops.is_empty() {
        return false;
    }
    let bt_low = badge.title.trim().to_lowercase();
    let mut matched_badge_drops = Vec::new();
    for d in &drops {
        let req = d["requiredMinutesWatched"].as_u64().unwrap_or(0) as u32;
        let has_badge_edge = d["benefitEdges"]
            .as_array()
            .map(|a| a.iter().any(|e| e["benefit"]["distributionType"].as_str() == Some("BADGE")))
            .unwrap_or(false);
        let dname = d["name"].as_str().unwrap_or("").to_lowercase();
        let bname = d["benefitEdges"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|e| e["benefit"]["name"].as_str())
            .unwrap_or("")
            .to_lowercase();
        let title_hit = bt_low.chars().count() >= 4
            && (dname.contains(&bt_low) || bname.contains(&bt_low) || bt_low.contains(&bname) && bname.chars().count() >= 4);
        let req_hit = badge.required_minutes > 0 && req == badge.required_minutes && has_badge_edge;
        if title_hit || req_hit || (drops.len() == 1) {
            matched_badge_drops.push(d);
        }
    }
    if matched_badge_drops.is_empty() {
        return false;
    }
    matched_badge_drops
        .iter()
        .all(|d| is_drop_done(d, &claimed_ids, already_claimed_insts, auto_claim))
}

fn drop_progress_for(camp: &Value, inventory: &Value, hints: &[String], req_hint: u32) -> Option<DropProgressLive> {
    let cid = camp["id"].as_str()?;
    let inv_c = inventory["dropCampaignsInProgress"]
        .as_array()
        .and_then(|a| a.iter().find(|c| c["id"].as_str() == Some(cid)));
    let drops = inv_c.map(TwitchClient::free_drops).unwrap_or_else(|| TwitchClient::free_drops(camp));
    let mut exact_req: Option<DropProgressLive> = None;
    let mut matched: Option<DropProgressLive> = None;
    let mut fallback: Option<DropProgressLive> = None;
    let mut max_cur: u32 = 0;

    for d in drops {
        let claimed = d["self"]["isClaimed"].as_bool().unwrap_or(false);
        let req = d["requiredMinutesWatched"].as_u64().unwrap_or(0) as u32;
        let cur = d["self"]["currentMinutesWatched"].as_u64().unwrap_or(0) as u32;
        if cur > max_cur {
            max_cur = cur;
        }
        if !claimed && req > 0 {
            let dname = d["name"].as_str().unwrap_or("");
            let bname = d["benefitEdges"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|e| e["benefit"]["name"].as_str())
                .unwrap_or("");
            let is_badge_benefit = d["benefitEdges"]
                .as_array()
                .map(|a| a.iter().any(|e| e["benefit"]["distributionType"].as_str() == Some("BADGE")))
                .unwrap_or(false);
            let hay = format!("{} {}", dname, bname).to_lowercase();
            let hit = !hints.is_empty()
                && hints.iter().any(|h| {
                    let hl = h.trim().to_lowercase();
                    hl.chars().count() >= 4 && hay.contains(&hl)
                });
            let name = if !dname.is_empty() { dname } else if !bname.is_empty() { bname } else { "Дропс" }.to_string();
            let item = DropProgressLive { name, current: cur, required: req };
            if req_hint > 0 && req == req_hint {
                exact_req = Some(item.clone());
            }
            if hit || (is_badge_benefit && matched.is_none()) {
                matched = Some(item);
                if hit { break; }
            } else if fallback.is_none() {
                fallback = Some(item);
            }
        }
    }
    let mut out = exact_req.or(matched).or(fallback)?;
    if req_hint > 0 && out.required < req_hint {
        out.required = req_hint;
        out.current = max_cur.min(req_hint);
    }
    Some(out)
}

fn refresh_live_progress(targets: &mut [LiveTarget], inventory: &Value) {
    let Some(campaigns) = inventory["dropCampaignsInProgress"].as_array() else { return; };
    for target in targets.iter_mut() {
        let Some(campaign_id) = target.campaign_id.as_deref() else { continue; };
        let Some(campaign) = campaigns.iter().find(|c| c["id"].as_str() == Some(campaign_id)) else { continue; };
        let Some(progress) = target.drop_progress.as_mut() else { continue; };
        let mut exact_cur: Option<u32> = None;
        let mut max_cur: u32 = 0;
        for drop in TwitchClient::free_drops(campaign) {
            let current = drop["self"]["currentMinutesWatched"].as_u64().unwrap_or(0) as u32;
            let required = drop["requiredMinutesWatched"].as_u64().unwrap_or(0) as u32;
            if current > max_cur {
                max_cur = current;
            }
            if required == progress.required && progress.required > 0 {
                exact_cur = Some(current);
                break;
            }
        }
        progress.current = exact_cur.unwrap_or(max_cur).min(progress.required.max(max_cur));
    }
}

async fn find_stream_for_campaign(
    client: &TwitchClient,
    camp: &Value,
    priority_channels: &[String],
) -> Option<StreamInfo> {
    if let Some(chans) = camp["allow"]["channels"].as_array() {
        for ch in chans.iter().take(6) {
            if let Some(lg) = ch["name"].as_str() {
                if let Ok(Some(st)) = client.get_stream_info(lg).await {
                    return Some(st);
                }
            }
        }
    }
    let gname = camp["game"]["name"].as_str().unwrap_or("");
    if !gname.is_empty() {
        for lg in priority_channels {
            if let Ok(Some(st)) = client.get_stream_info(lg).await {
                if st.game_name.eq_ignore_ascii_case(gname) {
                    return Some(st);
                }
            }
        }
        if let Ok(streams) = client.get_game_live_streams(gname, true, 5).await {
            if let Some(first) = streams.into_iter().next() {
                return Some(first);
            }
        }
        if let Ok(streams) = client.get_game_live_streams(gname, false, 5).await {
            if let Some(first) = streams.into_iter().next() {
                return Some(first);
            }
        }
    }
    None
}

#[derive(Clone)]
pub struct MinerController {
    pub store: SharedStore,
    pub http: reqwest::Client,
    pub running: Arc<AtomicBool>,
    pub run_gen: Arc<AtomicU64>,
    pub wakeup: Arc<Notify>,
    pub replan_requested: Arc<AtomicBool>,
    pub app: Option<AppHandle>,
}

impl MinerController {
    pub fn new(store: SharedStore, http: reqwest::Client, app: Option<AppHandle>) -> Self {
        Self {
            store,
            http,
            running: Arc::new(AtomicBool::new(false)),
            run_gen: Arc::new(AtomicU64::new(0)),
            wakeup: Arc::new(Notify::new()),
            replan_requested: Arc::new(AtomicBool::new(false)),
            app,
        }
    }

    fn emit_update(&self) {
        if let Some(a) = &self.app {
            let _ = a.emit("miner:update", ());
        }
    }

    async fn update_tray_tooltip(&self) {
        let Some(a) = &self.app else { return };
        let Some(tray) = a.tray_by_id("main_tray") else { return };
        let tip = {
            let s = self.store.read().await;
            if !s.runtime.running {
                "Badges Tracker — Ожидание".to_string()
            } else if let Some(w) = s.runtime.watching.first() {
                if let Some(dp) = &w.drop_progress {
                    format!("Badges Tracker — {} ({}/{} мин)", w.channel_display, dp.current, dp.required)
                } else {
                    format!("Badges Tracker — Фарм: {}", w.channel_display)
                }
            } else {
                "Badges Tracker — Поиск стримов…".to_string()
            }
        };
        let _ = tray.set_tooltip(Some(&tip));
    }

    pub async fn start(&self) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let my_gen = self.run_gen.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut s = self.store.write().await;
            s.runtime.running = true;
            s.runtime.state_label = "Инициализация модуля сбора…".into();
            s.add_log("Майнер запущен");
        }
        self.emit_update();
        self.update_tray_tooltip().await;

        let ctrl = self.clone();
        tokio::spawn(async move {
            ctrl.run_loop(my_gen).await;
        });
    }

    pub async fn stop(&self) {
        self.run_gen.fetch_add(1, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        self.wakeup.notify_one();
        {
            let mut s = self.store.write().await;
            s.runtime.running = false;
            s.runtime.state_label = "Остановлен".into();
            s.runtime.watching.clear();
            s.runtime.no_stream_keys.clear();
            s.add_log("Майнер остановлен");
        }
        self.emit_update();
        self.update_tray_tooltip().await;
    }

    async fn build_client(&self) -> Option<(String, String, TwitchClient)> {
        let (uid, login, mut tok, refresh, dev) = {
            let s = self.store.read().await;
            let acc = s.active_account()?;
            (
                acc.user_id.clone(),
                acc.login.clone(),
                acc.access_token.clone()?,
                acc.refresh_token.clone(),
                if acc.device_id.is_empty() { s.data.device_id.clone() } else { acc.device_id.clone() },
            )
        };
        let mut client = TwitchClient::new(self.http.clone(), Some(tok.clone()), dev);
        if let Err(TwitchErr::Auth(_)) = client.validate_token(&tok).await {
            let Some(refresh_token) = refresh else {
                self.mark_auth_expired("Сессия Twitch истекла — подключите аккаунт заново").await;
                return None;
            };
            let Ok(new_tokens) = client.refresh_access_token(&refresh_token).await else {
                self.mark_auth_expired("Сессия Twitch истекла — подключите аккаунт заново").await;
                return None;
            };
            let Some(new_access) = new_tokens["access_token"].as_str() else {
                self.mark_auth_expired("Сессия Twitch истекла — подключите аккаунт заново").await;
                return None;
            };
            tok = new_access.to_string();
            let new_refresh = new_tokens["refresh_token"].as_str().map(str::to_string);
            client = TwitchClient::new(self.http.clone(), Some(tok), client.device_id.clone());
            let mut s = self.store.write().await;
            if let Some(acc) = s.active_account_mut() {
                acc.access_token = Some(new_access.to_string());
                if new_refresh.is_some() { acc.refresh_token = new_refresh; }
            }
            s.save();
            s.add_log("Twitch access token автоматически обновлён");
        }
        Some((uid, login, client))
    }

    async fn mark_auth_expired(&self, message: &str) {
        self.running.store(false, Ordering::SeqCst);
        self.wakeup.notify_waiters();
        let mut s = self.store.write().await;
        s.runtime.running = false;
        s.runtime.state_label = message.into();
        s.runtime.watching.clear();
        s.runtime.last_heartbeat_ok = false;
        s.add_log(message);
    }

    async fn claim_ready_drops(
        &self,
        client: &TwitchClient,
        inventory: &Value,
        already_claimed_insts: &mut HashSet<String>,
    ) -> bool {
        let auto_claim = {
            let s = self.store.read().await;
            s.active_account().map(|a| a.settings.auto_claim_drops).unwrap_or(true)
        };
        if !auto_claim {
            return false;
        }
        let mut changed = false;
        for c in inventory["dropCampaignsInProgress"].as_array().into_iter().flatten() {
            let cname = c["name"].as_str().unwrap_or("Twitch Drops");
            let gname = c["game"]["name"].as_str().unwrap_or("");
            let free = TwitchClient::free_drops(c);
            let mut all_claimed_in_c = !free.is_empty();
            for d in &free {
                let claimed = d["self"]["isClaimed"].as_bool().unwrap_or(false);
                let cur = d["self"]["currentMinutesWatched"].as_u64().unwrap_or(0);
                let req = d["requiredMinutesWatched"].as_u64().unwrap_or(0);
                let inst_id = d["self"]["dropInstanceID"].as_str().unwrap_or("");
                if claimed || (!inst_id.is_empty() && already_claimed_insts.contains(inst_id)) {
                    continue;
                }
                if req > 0 && cur >= req && !inst_id.is_empty() {
                    match client.claim_drop(inst_id).await {
                        Ok(ClaimOutcome::Claimed) => {
                            already_claimed_insts.insert(inst_id.to_string());
                            changed = true;
                            let dname = d["name"].as_str().unwrap_or("Награда");
                            let c_low = cname.trim().to_lowercase();
                            let d_low = dname.trim().to_lowercase();
                            let is_badge_drop = d["benefitEdges"]
                                .as_array()
                                .map(|a| a.iter().any(|e| e["benefit"]["distributionType"].as_str() == Some("BADGE")))
                                .unwrap_or(false);
                            let mut s = self.store.write().await;
                            if let Some(acc) = s.active_account_mut() {
                                acc.stats.drops_claimed += 1;
                                if c_low.chars().count() >= 4 && !acc.owned_badges_cache.contains(&c_low) {
                                    acc.owned_badges_cache.push(c_low.clone());
                                }
                                if d_low.chars().count() >= 4 && !acc.owned_badges_cache.contains(&d_low) {
                                    acc.owned_badges_cache.push(d_low.clone());
                                }
                                for e in d["benefitEdges"].as_array().into_iter().flatten() {
                                    if let Some(bn) = e["benefit"]["name"].as_str() {
                                        let bl = bn.trim().to_lowercase();
                                        if bl.chars().count() >= 4 && !acc.owned_badges_cache.contains(&bl) {
                                            acc.owned_badges_cache.push(bl);
                                        }
                                    }
                                }
                                if is_badge_drop {
                                    acc.settings.target_badges.retain(|b| {
                                        let bt = b.title.to_lowercase();
                                        let matches_c = c_low.chars().count() >= 4 && (bt.contains(&c_low) || c_low.contains(&bt));
                                        let matches_d = d_low.chars().count() >= 4 && (bt.contains(&d_low) || d_low.contains(&bt));
                                        let matches_kw = b.keywords.iter().any(|k| {
                                            let kl = k.trim().to_lowercase();
                                            kl.chars().count() >= 4 && kl != gname.trim().to_lowercase() && (c_low.contains(&kl) || d_low.contains(&kl))
                                        });
                                        !(matches_c || matches_d || matches_kw)
                                    });
                                }
                            }
                            s.data.lifetime_stats.drops_claimed += 1;
                            let msg = format!("Забрана награда: {} — {}", cname, dname);
                            s.add_log(&msg);
                            s.save();
                        }
                        Ok(ClaimOutcome::AlreadyClaimed) => {
                            already_claimed_insts.insert(inst_id.to_string());
                            changed = true;
                        }
                        Ok(ClaimOutcome::NotReady) | Err(_) => {
                            all_claimed_in_c = false;
                        }
                    }
                } else {
                    all_claimed_in_c = false;
                }
            }
            if all_claimed_in_c {
                changed = true;
            }
        }
        changed
    }

    async fn plan_targets(
        &self,
        client: &TwitchClient,
        skip_logins: &HashSet<String>,
        already_claimed_insts: &mut HashSet<String>,
    ) -> Result<Vec<LiveTarget>, TwitchErr> {
        let (acc_snap, dev_id) = {
            let s = self.store.read().await;
            let Some(a) = s.active_account() else { return Ok(Vec::new()); };
            (a.clone(), s.data.device_id.clone())
        };
        let _ = dev_id;
        let settings = &acc_snap.settings;
        let extra: Vec<String> = Vec::new();

        let mut targets: Vec<LiveTarget> = Vec::new();
        let mut used_logins: HashSet<String> = skip_logins.clone();
        let now_ts = Utc::now().timestamp();
        let own_login = acc_snap.login.to_lowercase();

        fn push_target(
            targets: &mut Vec<LiveTarget>,
            used_logins: &mut HashSet<String>,
            own_login: &str,
            _now_ts: i64,
            st: StreamInfo,
            role: &str,
            reason: String,
            camp: Option<&Value>,
            inv: &Value,
            hints: &[String],
            req_hint: u32,
        ) {
            let lg = st.login.to_lowercase();
            if lg == own_login || used_logins.contains(&lg) || targets.len() >= 2 {
                return;
            }
            used_logins.insert(lg);
            let dp = camp.and_then(|c| drop_progress_for(c, inv, hints, req_hint));
            targets.push(LiveTarget {
                channel_id: st.channel_id,
                channel_login: st.login,
                channel_display: st.display_name,
                game_name: if st.game_name.is_empty() { "Twitch".into() } else { st.game_name },
                game_id: st.game_id,
                broadcast_id: st.broadcast_id,
                viewer_count: st.viewer_count,
                role: role.to_string(),
                reason,
                campaign_id: camp.and_then(|c| c["id"].as_str().map(|s| s.to_string())),
                campaign_name: camp.and_then(|c| c["name"].as_str().map(|s| s.to_string())),
                started_at: 0,
                drop_progress: dp,
            });
        }

        // Fast path for the common Pokémon-only case. Campaign discovery
        // scans many pages and channels; it must not delay the first watch
        // heartbeat when no campaign selection is needed.
        let pokemon_only = settings.target_badges.len() == 1
            && settings.target_badges[0].kind == "pokemon"
            && settings.target_game_drops.is_empty();
        let pokemon_auto_only = settings.target_badges.is_empty() && settings.target_game_drops.is_empty() && settings.auto_pokemon_evo;
        let pokemon_due = settings.pokemon_last_day.as_deref() != Some(utc_today().as_str());
        if targets.is_empty()
            && (pokemon_only || pokemon_auto_only)
            && pokemon_due
        {
            let streams = match client.get_game_live_streams("Just Chatting", true, 5).await {
                Ok(v) if !v.is_empty() => Ok(v),
                _ => client.get_game_live_streams("Just Chatting", false, 5).await,
            };
            if let Ok(list) = streams {
                if let Some(st) = list.into_iter().next() {
                    let mins = settings.pokemon_today_minutes;
                    push_target(&mut targets, &mut used_logins, &own_login, now_ts, st, "pokemon", format!("Эволюция покемона ({}/20 мин)", mins), None, &Value::Null, &[], 0);
                    if !targets.is_empty() {
                        return Ok(targets);
                    }
                }
            }
        }

        let (drops, _rewards, inventory) = client.discover_all_campaigns(&extra).await?;
        self.claim_ready_drops(client, &inventory, already_claimed_insts).await;
        let owned_tokens = client.get_owned_badge_tokens().await.unwrap_or_default();
        if !owned_tokens.is_empty() {
            let mut s = self.store.write().await;
            if let Some(a) = s.active_account_mut() {
                let mut sorted: Vec<String> = owned_tokens.iter().cloned().collect();
                sorted.sort();
                a.owned_badges_cache = sorted;
            }
        }

        // Ordered queue mode: walk target_badges -> target_game_drops -> auto_pokemon_evo,
        // auto-advancing and removing completed targets as soon as they finish.
        let today = utc_today();
        let auto_claim = settings.auto_claim_drops;
        let mut active_drops: Vec<Value> = drops
            .iter()
            .filter(|c| {
                c["status"].as_str() != Some("EXPIRED")
                    && TwitchClient::is_free_campaign(c)
                    && !is_campaign_finished(
                        c,
                        &inventory,
                        &settings.ignored_campaigns,
                        &settings.daily_completed_campaigns,
                        &owned_tokens,
                        already_claimed_insts,
                        auto_claim,
                    )
            })
            .cloned()
            .collect();
        active_drops.sort_by(|a, b| {
            a["endAt"].as_str().unwrap_or("9999").cmp(b["endAt"].as_str().unwrap_or("9999"))
        });

        let mut completed_badge_ids: Vec<i64> = Vec::new();
        let mut completed_games: Vec<String> = Vec::new();
        let mut skipped_notices: Vec<String> = Vec::new();
        let mut no_stream_keys: Vec<String> = Vec::new();

        for badge in &settings.target_badges {
            if !targets.is_empty() { break; }
            if badge.kind == "pokemon" {
                if settings.pokemon_last_day.as_deref() != Some(today.as_str()) {
                    let streams = match client.get_game_live_streams("Just Chatting", true, 5).await {
                        Ok(v) if !v.is_empty() => Ok(v),
                        _ => client.get_game_live_streams("Just Chatting", false, 5).await,
                    };
                    if let Ok(list) = streams {
                        if let Some(st) = list.into_iter().next() {
                            let mins = settings.pokemon_today_minutes;
                            push_target(&mut targets, &mut used_logins, &own_login, now_ts, st, "pokemon", format!("Эволюция покемона ({}/20 мин)", mins), None, &inventory, &[], 0);
                        }
                    }
                    if targets.is_empty() {
                        skipped_notices.push("Нет активной трансляции для «Эволюция покемона» — перехожу к следующей цели".into());
                        no_stream_keys.push("pokemon:auto".into());
                    }
                }
                continue;
            }
            let single_target = vec![badge.clone()];
            let matching: Vec<Value> = active_drops
                .iter()
                .filter(|c| {
                    campaign_matches_targets(c, &single_target)
                        && !is_badge_campaign_done(c, badge, &inventory, already_claimed_insts, auto_claim)
                })
                .cloned()
                .collect();
            if matching.is_empty() {
                let any_in_drops = drops.iter().any(|c| TwitchClient::is_free_campaign(c) && campaign_matches_targets(c, &single_target));
                if any_in_drops {
                    completed_badge_ids.push(badge.post_id);
                    skipped_notices.push(format!("Значок «{}» выполнен — перехожу к следующей цели", badge.title));
                } else {
                    skipped_notices.push(format!("Нет активной трансляции или кампании для «{}» — перехожу к следующей цели", badge.title));
                    no_stream_keys.push(format!("badge:{}", badge.post_id));
                }
                continue;
            }
            let mut found_for_badge = false;
            for camp in matching {
                if let Some(st) = find_stream_for_campaign(client, &camp, &settings.priority_channels).await {
                    let cname = camp["name"].as_str().unwrap_or("Значок").to_string();
                    let mut hints = vec![badge.title.clone()];
                    hints.extend(badge.keywords.clone());
                    push_target(&mut targets, &mut used_logins, &own_login, now_ts, st, "badge", format!("Значок: {}", cname), Some(&camp), &inventory, &hints, badge.required_minutes);
                    found_for_badge = true;
                    break;
                }
            }
            if !found_for_badge {
                skipped_notices.push(format!("Нет активной трансляции для «{}» — перехожу к следующей цели", badge.title));
                no_stream_keys.push(format!("badge:{}", badge.post_id));
            }
        }

        if targets.is_empty() {
            for game_name in &settings.target_game_drops {
                if !targets.is_empty() { break; }
                let gn_low = game_name.trim().to_lowercase();
                let matching: Vec<Value> = active_drops
                    .iter()
                    .filter(|c| c["game"]["name"].as_str().unwrap_or("").trim().to_lowercase() == gn_low)
                    .cloned()
                    .collect();
                if matching.is_empty() {
                    let any_in_drops = drops.iter().any(|c| {
                        TwitchClient::is_free_campaign(c)
                            && c["game"]["name"].as_str().unwrap_or("").trim().to_lowercase() == gn_low
                    });
                    if any_in_drops {
                        completed_games.push(game_name.clone());
                        skipped_notices.push(format!("Дропсы «{}» выполнены — перехожу к следующей цели", game_name));
                    } else {
                        skipped_notices.push(format!("Нет активной трансляции для «{}» — перехожу к следующей цели", game_name));
                        no_stream_keys.push(format!("game:{}", gn_low));
                    }
                    continue;
                }
                let mut found_for_game = false;
                for camp in matching {
                    if let Some(st) = find_stream_for_campaign(client, &camp, &settings.priority_channels).await {
                        let cname = camp["name"].as_str().unwrap_or("Twitch Drops").to_string();
                        push_target(&mut targets, &mut used_logins, &own_login, now_ts, st, "game_drop", format!("Twitch Drops: {}", cname), Some(&camp), &inventory, &[], 0);
                        found_for_game = true;
                        break;
                    }
                }
                if !found_for_game {
                    skipped_notices.push(format!("Нет активной трансляции для «{}» — перехожу к следующей цели", game_name));
                    no_stream_keys.push(format!("game:{}", gn_low));
                }
            }
        }

        if targets.is_empty() && settings.auto_pokemon_evo && settings.pokemon_last_day.as_deref() != Some(today.as_str()) {
            let streams = match client.get_game_live_streams("Just Chatting", true, 5).await {
                Ok(v) if !v.is_empty() => Ok(v),
                _ => client.get_game_live_streams("Just Chatting", false, 5).await,
            };
            if let Ok(list) = streams {
                if let Some(st) = list.into_iter().next() {
                    let mins = settings.pokemon_today_minutes;
                    push_target(&mut targets, &mut used_logins, &own_login, now_ts, st, "pokemon", format!("Эволюция покемона ({}/20 мин)", mins), None, &inventory, &[], 0);
                }
            }
        }

        {
            let mut s = self.store.write().await;
            s.runtime.no_stream_keys = no_stream_keys;
        }

        if !completed_badge_ids.is_empty() || !completed_games.is_empty() || !skipped_notices.is_empty() {
            let mut s = self.store.write().await;
            if let Some(a) = s.active_account_mut() {
                a.settings.target_badges.retain(|b| !completed_badge_ids.contains(&b.post_id));
                a.settings.target_game_drops.retain(|g| !completed_games.contains(g));
            }
            for msg in skipped_notices {
                s.add_log(&msg);
            }
            s.save();
        }

        Ok(targets)
    }

    async fn run_loop(&self, my_gen: u64) {
        struct WatchSession {
            play_session_id: String,
            playlist_url: Option<(String, std::time::Instant)>,
            seen_segs: std::collections::VecDeque<String>,
            minutes_logged: u32,
            video_play_sent: bool,
            stream_started_at: Option<i64>,
        }
        let mut sessions: HashMap<String, WatchSession> = HashMap::new();
        let mut failed_logins: HashMap<String, std::time::Instant> = HashMap::new();
        let mut already_claimed_insts: HashSet<String> = HashSet::new();
        let mut last_sync_at = std::time::Instant::now() - std::time::Duration::from_secs(999);
        let mut last_spade_at = std::time::Instant::now();
        let mut last_rotate_at = std::time::Instant::now();

        while self.running.load(Ordering::SeqCst) && self.run_gen.load(Ordering::SeqCst) == my_gen {
            if self.replan_requested.swap(false, Ordering::SeqCst) {
                last_sync_at = std::time::Instant::now() - std::time::Duration::from_secs(999);
            }
            let Some((uid, _login, client)) = self.build_client().await else {
                let mut s = self.store.write().await;
                if s.active_account().is_none() {
                    s.runtime.state_label = "Нет подключённого аккаунта Twitch".into();
                }
                s.runtime.watching.clear();
                drop(s);
                self.emit_update();
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
                    _ = self.wakeup.notified() => {}
                }
                continue;
            };

            let watching_empty = {
                let s = self.store.read().await;
                s.runtime.watching.is_empty()
            };
            let sync_interval_secs = if watching_empty { 45 } else { 300 };
            if last_sync_at.elapsed() >= std::time::Duration::from_secs(sync_interval_secs) {
                last_sync_at = std::time::Instant::now();
                failed_logins.retain(|_, ts| ts.elapsed() < std::time::Duration::from_secs(60));
                {
                    let mut s = self.store.write().await;
                    s.runtime.state_label = "Поиск активных трансляций…".into();
                }
                self.emit_update();

                let skip_set: HashSet<String> = failed_logins.keys().cloned().collect();
                let mut plan_res = self.plan_targets(&client, &skip_set, &mut already_claimed_insts).await;
                if let Ok(ref v) = plan_res {
                    if v.is_empty() && !failed_logins.is_empty() {
                        // Only fallback to failed_logins if no other live streamer exists
                        failed_logins.clear();
                        plan_res = self.plan_targets(&client, &HashSet::new(), &mut already_claimed_insts).await;
                    }
                }

                let mut queue_all_done = false;
                match plan_res {
                    Ok(mut new_targets) => {
                        if !self.running.load(Ordering::SeqCst) || self.run_gen.load(Ordering::SeqCst) != my_gen {
                            break;
                        }
                        let old_starts: HashMap<String, i64> = {
                            let s = self.store.read().await;
                            s.runtime.watching.iter().map(|t| (t.channel_login.clone(), t.started_at)).collect()
                        };
                        for t in &mut new_targets {
                            if let Some(&ts) = old_starts.get(&t.channel_login) {
                                t.started_at = ts;
                            }
                        }
                        let mut s = self.store.write().await;
                        s.runtime.watching = new_targets;
                        let queue_empty = s.active_account().map(|a| {
                            a.settings.target_badges.is_empty()
                                && a.settings.target_game_drops.is_empty()
                                && !a.settings.auto_pokemon_evo
                        }).unwrap_or(true);
                        if s.runtime.watching.is_empty() && queue_empty {
                            queue_all_done = true;
                        } else {
                            s.runtime.state_label = if s.runtime.watching.is_empty() {
                                "Ожидание (нет активных стримов и дропсов)".into()
                            } else {
                                let names: Vec<_> = s.runtime.watching.iter().map(|t| t.channel_display.as_str()).collect();
                                format!("Фарм: {}", names.join(", "))
                            };
                        }
                    }
                    Err(TwitchErr::Auth(e)) => {
                        // Try silent token refresh right inside the active miner loop
                        let refreshed = {
                            let refresh_opt = {
                                let s = self.store.read().await;
                                s.active_account().and_then(|a| a.refresh_token.clone())
                            };
                            if let Some(rtok) = refresh_opt {
                                if let Ok(new_tokens) = client.refresh_access_token(&rtok).await {
                                    if let Some(new_access) = new_tokens["access_token"].as_str() {
                                        let new_refresh = new_tokens["refresh_token"].as_str().map(str::to_string);
                                        let mut s = self.store.write().await;
                                        if let Some(acc) = s.active_account_mut() {
                                            acc.access_token = Some(new_access.to_string());
                                            if new_refresh.is_some() { acc.refresh_token = new_refresh; }
                                        }
                                        s.save();
                                        s.add_log("Токен Twitch автоматически продлён во время фарма");
                                        true
                                    } else { false }
                                } else { false }
                            } else { false }
                        };
                        if refreshed {
                            last_sync_at = std::time::Instant::now() - std::time::Duration::from_secs(999);
                        } else {
                            let mut s = self.store.write().await;
                            s.runtime.state_label = format!("Сессия Twitch истекла: {}", e);
                            s.runtime.watching.clear();
                            s.add_log(format!("Ошибка авторизации Twitch: {}", e));
                        }
                    }
                    Err(TwitchErr::Api(e)) => {
                        // Retry campaign discovery in 15s instead of waiting full 5 minutes
                        last_sync_at = std::time::Instant::now() - std::time::Duration::from_secs(285);
                        let mut s = self.store.write().await;
                        s.add_log(format!("Ошибка API Twitch: {}", e));
                    }
                }
                if queue_all_done {
                    self.running.store(false, Ordering::SeqCst);
                    {
                        let mut s = self.store.write().await;
                        s.runtime.running = false;
                        s.runtime.state_label = "Все цели из очереди выполнены".into();
                        s.runtime.watching.clear();
                        s.runtime.no_stream_keys.clear();
                        s.add_log("Все цели из очереди выполнены");
                    }
                    self.emit_update();
                    self.update_tray_tooltip().await;
                    break;
                }
                self.emit_update();
                self.update_tray_tooltip().await;
            }

            // Heartbeat watch tick (5s HLS segments + 60s Spade minute-watched)
            let watching = {
                let s = self.store.read().await;
                s.runtime.watching.clone()
            };

            // Prune sessions for channels no longer being watched
            sessions.retain(|k, _| watching.iter().any(|t| &t.channel_login == k));

            if !watching.is_empty() {
                let send_spade = last_spade_at.elapsed() >= std::time::Duration::from_secs(59);
                if send_spade {
                    last_spade_at = std::time::Instant::now();
                }
                let mut any_ok = false;
                let mut ended_logins: Vec<String> = Vec::new();
                let mut updated_watching = watching.clone();

                for t in &mut updated_watching {
                    let lg = t.channel_login.clone();
                    let sess = sessions.entry(lg.clone()).or_insert_with(|| WatchSession {
                        play_session_id: format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>()),
                        playlist_url: None,
                        seen_segs: std::collections::VecDeque::new(),
                        minutes_logged: 0,
                        video_play_sent: false,
                        stream_started_at: None,
                    });

                    if !sess.video_play_sent {
                        let _ = client
                            .send_spade_event("video-play", None, &sess.play_session_id, &uid, &t.channel_id, &lg, &t.broadcast_id, &t.game_name, &t.game_id)
                            .await;
                        sess.video_play_sent = true;
                        last_spade_at = std::time::Instant::now();
                    }

                    let pl = if let Some((u, at)) = &sess.playlist_url {
                        if at.elapsed() < std::time::Duration::from_secs(150) { Some(u.clone()) } else { sess.playlist_url = None; None }
                    } else { None };
                    let pl = if pl.is_some() { pl } else if let Some(u) = client.get_hls_playlist_url(&lg, &sess.play_session_id).await {
                        sess.playlist_url = Some((u.clone(), std::time::Instant::now())); Some(u)
                    } else { None };

                    let mut hls_ok = false;
                    if let Some(u) = pl {
                        hls_ok = client.send_hls_watch_tick(&u, &mut sess.seen_segs).await;
                        if !hls_ok {
                            sess.playlist_url = None;
                            // Immediately check if stream went offline / changed
                            if let Some(fresh_u) = client.get_hls_playlist_url(&lg, &sess.play_session_id).await {
                                sess.playlist_url = Some((fresh_u.clone(), std::time::Instant::now()));
                                hls_ok = client.send_hls_watch_tick(&fresh_u, &mut sess.seen_segs).await;
                            } else {
                                ended_logins.push(lg.clone());
                            }
                        }
                    } else {
                        ended_logins.push(lg.clone());
                    }

                    if hls_ok && sess.stream_started_at.is_none() {
                        sess.stream_started_at = Some(chrono::Utc::now().timestamp());
                    }
                    t.started_at = sess.stream_started_at.unwrap_or(0);

                    let mut spade_ok = false;
                    if send_spade {
                        sess.minutes_logged += 1;
                        spade_ok = client
                            .send_spade_event(
                                "minute-watched",
                                Some(sess.minutes_logged),
                                &sess.play_session_id,
                                &uid,
                                &t.channel_id,
                                &lg,
                                &t.broadcast_id,
                                &t.game_name,
                                &t.game_id,
                            )
                            .await;
                    }
                    if hls_ok || spade_ok {
                        any_ok = true;
                    }
                }
                if !ended_logins.is_empty() {
                    let mut s = self.store.write().await;
                    for lg in &ended_logins {
                        failed_logins.insert(lg.to_lowercase(), std::time::Instant::now());
                        sessions.remove(lg);
                        s.add_log(format!("Трансляция @{} завершилась или упала — ищу другой канал…", lg));
                    }
                    drop(s);
                    last_sync_at = std::time::Instant::now() - std::time::Duration::from_secs(999);
                    continue;
                }

                if send_spade && any_ok {
                    let mut s = self.store.write().await;
                    if let Some(last) = s.data.minute_history.last_mut() {
                        *last += 1;
                    }
                    s.data.lifetime_stats.minutes_sent += 1;
                    let mut streak_inc = false;
                    let mut poke_done = false;
                    if let Some(acc) = s.active_account_mut() {
                        acc.stats.minutes_sent += 1;
                        let today = utc_today();
                        for t in &updated_watching {
                            if t.role == "pokemon" {
                                acc.settings.pokemon_today_minutes += 1;
                                if acc.settings.pokemon_today_minutes >= 20 {
                                    acc.settings.pokemon_last_day = Some(today.clone());
                                    acc.settings.pokemon_today_minutes = 0;
                                    acc.settings.auto_pokemon_evo = false;
                                    acc.settings.target_badges.retain(|b| b.kind != "pokemon");
                                    last_sync_at = std::time::Instant::now() - std::time::Duration::from_secs(999);
                                    poke_done = true;
                                }
                            } else if t.role == "streak" {
                                let rec = acc.streak_state.entry(t.channel_login.clone()).or_default();
                                rec.last_broadcast_id = Some(t.broadcast_id.clone());
                                rec.watched_minutes += 1;
                                if rec.watched_minutes >= 8 && !rec.streak_done {
                                    rec.streak_done = true;
                                    acc.stats.streaks_extended += 1;
                                    streak_inc = true;
                                    last_sync_at = std::time::Instant::now() - std::time::Duration::from_secs(999);
                                }
                            }
                        }
                    }
                    if streak_inc {
                        s.data.lifetime_stats.streaks_extended += 1;
                    }
                    if poke_done {
                        s.add_log("Эволюция покемона на сегодня завершена (20/20 мин)");
                    }
                    s.save();
                }

                // Twitch is authoritative for drop progress. Refresh it on
                // the minute cadence so the UI stays correct after the app is
                // minimized and does not rely on a local estimated counter.
                if send_spade {
                    if let Ok(inventory) = client.get_inventory().await {
                        refresh_live_progress(&mut updated_watching, &inventory);
                        let claimed_now = self.claim_ready_drops(&client, &inventory, &mut already_claimed_insts).await;
                        let goal_reached = updated_watching.iter().any(|t| {
                            t.drop_progress
                                .as_ref()
                                .map(|d| d.required > 0 && d.current >= d.required)
                                .unwrap_or(false)
                        });
                        if claimed_now || goal_reached {
                            last_sync_at = std::time::Instant::now() - std::time::Duration::from_secs(999);
                        }
                    }
                }

                if !self.running.load(Ordering::SeqCst) || self.run_gen.load(Ordering::SeqCst) != my_gen {
                    break;
                }
                {
                    let mut s = self.store.write().await;
                    s.runtime.watching = updated_watching;
                    s.runtime.last_heartbeat_at = Some(Local::now().format("%H:%M:%S").to_string());
                    s.runtime.last_heartbeat_ok = any_ok;
                }
                self.emit_update();
                self.update_tray_tooltip().await;
            }

            // Badge auto-rotation
            let rotate_cfg = {
                let s = self.store.read().await;
                s.active_account().map(|a| (a.settings.auto_badge_rotate, a.settings.badge_rotate_minutes)).unwrap_or((false, 15))
            };
            if rotate_cfg.0 && last_rotate_at.elapsed() >= std::time::Duration::from_secs((rotate_cfg.1.max(5) * 60) as u64) {
                last_rotate_at = std::time::Instant::now();
                if let Ok((_, avail)) = client.get_chat_badges().await {
                    if !avail.is_empty() {
                        let pick = &avail[rand::random::<usize>() % avail.len()];
                        if client.select_global_badge(&pick.set_id, &pick.version).await.is_ok() {
                            let mut s = self.store.write().await;
                            if let Some(a) = s.active_account_mut() {
                                a.stats.badges_rotated += 1;
                            }
                            s.save();
                        }
                    }
                }
            }

            if last_sync_at.elapsed() >= std::time::Duration::from_secs(300) {
                continue;
            }

            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(4)) => {}
                _ = self.wakeup.notified() => {
                    last_sync_at = std::time::Instant::now() - std::time::Duration::from_secs(999);
                    continue;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn badge_campaign_done_advances_even_with_extra_campaign_drops() {
        let camp = json!({
            "id": "c1",
            "name": "2026 Grand Finals IV",
            "timeBasedDrops": [
                {
                    "id": "d_badge",
                    "name": "Frogjolnir Badge",
                    "requiredMinutesWatched": 120,
                    "self": { "currentMinutesWatched": 120, "isClaimed": true, "dropInstanceID": "inst1" },
                    "benefitEdges": [{ "benefit": { "id": "b1", "name": "Marvel Rivals Frogjolnir", "distributionType": "BADGE" } }]
                },
                {
                    "id": "d_extra",
                    "name": "Extra Spray",
                    "requiredMinutesWatched": 240,
                    "self": { "currentMinutesWatched": 120, "isClaimed": false, "dropInstanceID": "inst2" },
                    "benefitEdges": [{ "benefit": { "id": "b2", "name": "Extra Spray", "distributionType": "DIRECT_ENTITLEMENT" } }]
                }
            ]
        });
        let inv = json!({ "dropCampaignsInProgress": [camp.clone()], "gameEventDrops": [] });
        let badge = TargetBadge {
            post_id: 1,
            title: "Marvel Rivals Frogjolnir".into(),
            kind: "free".into(),
            keywords: vec!["marvel rivals".into()],
            required_minutes: 120,
        };
        assert!(is_badge_campaign_done(&camp, &badge, &inv, &HashSet::new(), true));
    }

    #[test]
    fn already_claimed_instance_marks_campaign_finished() {
        let camp = json!({
            "id": "c2",
            "name": "Test Drop",
            "timeBasedDrops": [
                {
                    "id": "d1",
                    "name": "Drop 1",
                    "requiredMinutesWatched": 30,
                    "self": { "currentMinutesWatched": 30, "isClaimed": false, "dropInstanceID": "inst_done" },
                    "benefitEdges": [{ "benefit": { "id": "b1", "name": "Reward 1", "distributionType": "DIRECT_ENTITLEMENT" } }]
                }
            ]
        });
        let inv = json!({ "dropCampaignsInProgress": [camp.clone()], "gameEventDrops": [] });
        let mut already = HashSet::new();
        assert!(!is_campaign_finished(&camp, &inv, &[], &HashMap::new(), &HashSet::new(), &already, true));
        already.insert("inst_done".into());
        assert!(is_campaign_finished(&camp, &inv, &[], &HashMap::new(), &HashSet::new(), &already, true));
    }
}
