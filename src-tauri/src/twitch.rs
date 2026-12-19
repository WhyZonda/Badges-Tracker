use base64::Engine as _;
use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::Arc;
use tokio::sync::RwLock;
use std::time::{Duration, Instant};

pub const TWITCH_CLIENT_ID: &str = "ue6666qo983tsx6so1t0vnawi233wa";
pub const TWITCH_CLIENT_URL: &str = "https://android.tv.twitch.tv";
pub const TWITCH_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 7.1; Smart Box C1) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36";
pub const TWITCH_GQL_URL: &str = "https://gql.twitch.tv/gql";
pub const TWITCH_OAUTH_DEVICE_URL: &str = "https://id.twitch.tv/oauth2/device";
pub const TWITCH_OAUTH_TOKEN_URL: &str = "https://id.twitch.tv/oauth2/token";
pub const TWITCH_OAUTH_VALIDATE_URL: &str = "https://id.twitch.tv/oauth2/validate";
pub const TWITCH_OAUTH_REVOKE_URL: &str = "https://id.twitch.tv/oauth2/revoke";

fn gql_hash(key: &str) -> (&'static str, &'static str) {
    match key {
        "GetStreamInfo" => ("VideoPlayerStreamInfoOverlayChannel", "198492e0857f6aedead9665c81c5a06d67b25b58034649687124083ff288597d"),
        "ClaimCommunityPoints" => ("ClaimCommunityPoints", "46aaeebe02c99afdf4fc97c7c0cba964124bf6b0af229395f1f6d1feed05b3d0"),
        "ChannelPointsContext" => ("ChannelPointsContext", "374314de591e69925fce3ddc2bcf085796f56ebb8cad67a0daa3165c03adc345"),
        "ClaimDrop" => ("DropsPage_ClaimDropRewards", "a455deea71bdc9015b78eb49f4acfbce8baa7ccbedd28e549bb025bd0f751930"),
        "Inventory" => ("Inventory", "8337eb8541b314040b0edde0c09c5c7a2783ba1960aa9edfbf3bac16d0fec404"),
        "CurrentDrop" => ("DropCurrentSessionContext", "4d06b702d25d652afb9ef835d2a550031f1cf762b193523a92166f40ea3d142b"),
        "Campaigns" => ("ViewerDropsDashboard", "c16bb890cc8ce7647a96ee69cd313d423a378a3dedadf630a1017cde18975feb"),
        "AvailableDrops" => ("DropsHighlightService_AvailableDrops", "782dad0f032942260171d2d80a654f88bdd0c5a9dddc392e9bc92218a0f42d20"),
        "GameDirectory" => ("DirectoryPage_Game", "86bcceb4e8b1a51256ff8eed8bd8aae4acacf80d737efe904f84f3aeadf8cafd"),
        "SlugRedirect" => ("DirectoryGameRedirect", "1f0300090caceec51f33c5e20647aceff9017f740f223c3c532ba6fa59f6b6cc"),
        // Twitch rotated this persisted query hash. The old hash returns
        // HTTP 200 with an empty data object, which looks like an offline
        // stream and prevents HLS watch heartbeats from starting.
        "PlaybackAccessToken" => ("PlaybackAccessToken", "0828119ded1c13477966434e15800ff57ddacf13ba1911c129dc2200705b0712"),
        _ => ("", ""),
    }
}

#[derive(Debug, Clone)]
pub enum TwitchErr {
    Auth(String),
    Api(String),
}

impl std::fmt::Display for TwitchErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TwitchErr::Auth(s) | TwitchErr::Api(s) => write!(f, "{}", s),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceAuthStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamInfo {
    pub channel_id: String,
    pub login: String,
    pub display_name: String,
    pub broadcast_id: String,
    pub game_name: String,
    pub game_id: String,
    pub viewer_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DropRewardItem {
    pub name: String,
    pub image_url: String,
    pub badge_text: String,
    pub claimed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameDropsGroup {
    pub key: String,
    pub game_name: String,
    pub box_url: String,
    pub camp_names: Vec<String>,
    pub camp_ids: Vec<String>,
    pub is_free: bool,
    pub in_progress: bool,
    pub all_claimed: bool,
    pub end_raw: String,
    pub rewards: Vec<DropRewardItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatBadgeInfo {
    pub id: String,
    pub set_id: String,
    pub version: String,
    pub title: String,
    pub image_url: String,
}

#[derive(Debug, Clone)]
pub struct TwitchClient {
    pub http: reqwest::Client,
    pub access_token: Option<String>,
    pub device_id: String,
    pub session_id: String,
    integrity: Arc<RwLock<Option<(String, Instant)>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimOutcome {
    Claimed,
    AlreadyClaimed,
    NotReady,
}

impl TwitchClient {
    pub fn new(http: reqwest::Client, access_token: Option<String>, device_id: String) -> Self {
        let session_id = format!("{:016x}", rand::random::<u64>());
        Self { http, access_token, device_id, session_id, integrity: Arc::new(RwLock::new(None)) }
    }

    fn oauth_headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("Accept", HeaderValue::from_static("application/json"));
        h.insert("Client-Id", HeaderValue::from_static(TWITCH_CLIENT_ID));
        h.insert("Origin", HeaderValue::from_static(TWITCH_CLIENT_URL));
        h.insert("Referer", HeaderValue::from_static(TWITCH_CLIENT_URL));
        h.insert("User-Agent", HeaderValue::from_static(TWITCH_USER_AGENT));
        if let Ok(v) = HeaderValue::from_str(&self.device_id) {
            h.insert("X-Device-Id", v);
        }
        h
    }

    async fn gql_headers(&self) -> Result<HeaderMap, TwitchErr> {
        let tok = self.access_token.as_deref().ok_or_else(|| TwitchErr::Auth("Twitch token missing".into()))?;
        let mut h = self.oauth_headers();
        h.insert("Accept", HeaderValue::from_static("*/*"));
        let auth_val = HeaderValue::from_str(&format!("OAuth {}", tok))
            .map_err(|e| TwitchErr::Api(e.to_string()))?;
        h.insert("Authorization", auth_val);
        if let Ok(v) = HeaderValue::from_str(&self.session_id) {
            h.insert("Client-Session-Id", v);
        }
        if let Some((token, expires)) = self.integrity.read().await.as_ref() {
            if *expires > Instant::now() {
                if let Ok(v) = HeaderValue::from_str(token) { h.insert("Client-Integrity", v); }
            }
        }
        Ok(h)
    }

    async fn refresh_integrity(&self) {
        let Some(tok) = self.access_token.as_deref() else { return; };
        let mut h = self.oauth_headers();
        h.insert("Origin", HeaderValue::from_static("https://www.twitch.tv"));
        h.insert("Referer", HeaderValue::from_static("https://www.twitch.tv/"));
        let Ok(resp) = self.http.post("https://gql.twitch.tv/integrity").headers(h)
            .header("Authorization", format!("OAuth {}", tok)).body("").send().await else { return; };
        let Ok(v) = resp.json::<Value>().await else { return; };
        let token = v["token"].as_str().or_else(|| v["data"]["token"].as_str())
            .or_else(|| v["integrityToken"].as_str()).map(str::to_string);
        if let Some(token) = token {
            let ttl = v["expiration"].as_u64().unwrap_or(300).min(600);
            *self.integrity.write().await = Some((token, Instant::now() + Duration::from_secs(ttl.saturating_sub(15))));
        }
    }

    pub async fn start_device_auth(&self) -> Result<DeviceAuthStart, TwitchErr> {
        let resp = self
            .http
            .post(TWITCH_OAUTH_DEVICE_URL)
            .headers(self.oauth_headers())
            .form(&[("client_id", TWITCH_CLIENT_ID), ("scopes", "")])
            .send()
            .await
            .map_err(|e| TwitchErr::Api(e.to_string()))?;
        let status = resp.status();
        let data: Value = resp.json().await.map_err(|e| TwitchErr::Api(e.to_string()))?;
        if !status.is_success() {
            return Err(TwitchErr::Api(format!("Device auth error {}: {}", status, data)));
        }
        serde_json::from_value(data).map_err(|e| TwitchErr::Api(e.to_string()))
    }

    pub async fn poll_device_token(&self, device_code: &str) -> Result<Option<Value>, TwitchErr> {
        let resp = self
            .http
            .post(TWITCH_OAUTH_TOKEN_URL)
            .headers(self.oauth_headers())
            .form(&[
                ("client_id", TWITCH_CLIENT_ID),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await
            .map_err(|e| TwitchErr::Api(e.to_string()))?;
        let status = resp.status();
        let data: Value = resp.json().await.map_err(|e| TwitchErr::Api(e.to_string()))?;
        if status.is_success() {
            return Ok(Some(data));
        }
        let msg = data["message"].as_str().unwrap_or("").to_lowercase();
        if status.as_u16() == 400 && (msg.contains("authorization_pending") || msg.contains("slow_down")) {
            return Ok(None);
        }
        Err(TwitchErr::Auth(format!("Token polling failed ({}): {}", status, data)))
    }

    pub async fn validate_token(&self, token: &str) -> Result<Value, TwitchErr> {
        let resp = self
            .http
            .get(TWITCH_OAUTH_VALIDATE_URL)
            .header("Authorization", format!("OAuth {}", token))
            .header("User-Agent", TWITCH_USER_AGENT)
            .send()
            .await
            .map_err(|e| TwitchErr::Api(e.to_string()))?;
        let status = resp.status();
        let data: Value = resp.json().await.map_err(|e| TwitchErr::Api(e.to_string()))?;
        if !status.is_success() {
            return Err(TwitchErr::Auth(format!("Invalid token ({}): {}", status, data)));
        }
        // Note: Twitch returns expires_in: 0 for non-expiring 1st-party device tokens even when valid (200 OK)
        if data["user_id"].as_str().unwrap_or("").is_empty() {
            return Err(TwitchErr::Auth("Twitch validate response missing user_id".into()));
        }
        Ok(data)
    }

    pub async fn refresh_access_token(&self, refresh_token: &str) -> Result<Value, TwitchErr> {
        let resp = self
            .http
            .post(TWITCH_OAUTH_TOKEN_URL)
            .headers(self.oauth_headers())
            .form(&[
                ("client_id", TWITCH_CLIENT_ID),
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ])
            .send()
            .await
            .map_err(|e| TwitchErr::Api(e.to_string()))?;
        let status = resp.status();
        let data: Value = resp.json().await.map_err(|e| TwitchErr::Api(e.to_string()))?;
        if !status.is_success() {
            return Err(TwitchErr::Auth(format!("Token refresh failed ({}): {}", status, data)));
        }
        Ok(data)
    }

    pub async fn revoke_token(&self, token: &str) {
        if token.trim().is_empty() {
            return;
        }
        let _ = self
            .http
            .post(TWITCH_OAUTH_REVOKE_URL)
            .timeout(Duration::from_secs(5))
            .form(&[("client_id", TWITCH_CLIENT_ID), ("token", token)])
            .send()
            .await;
    }

    async fn gql_post(&self, payload: Value) -> Result<Value, TwitchErr> {
        if self.integrity.read().await.as_ref().map(|(_, e)| *e <= Instant::now()).unwrap_or(true) {
            self.refresh_integrity().await;
        }
        let headers = self.gql_headers().await?;
        let resp = self
            .http
            .post(TWITCH_GQL_URL)
            .headers(headers)
            .json(&payload)
            .send()
            .await
            .map_err(|e| TwitchErr::Api(e.to_string()))?;
        let status = resp.status().as_u16();
        if status == 401 {
            return Err(TwitchErr::Auth("Twitch session expired (401)".into()));
        }
        let data: Value = resp.json().await.map_err(|e| TwitchErr::Api(e.to_string()))?;
        if let Some(errs) = data.get("errors").and_then(|v| v.as_array()) {
            let msg = errs
                .iter()
                .filter_map(|e| e["message"].as_str())
                .collect::<Vec<_>>()
                .join("; ");
            if msg.to_lowercase().contains("unauthenticated") {
                return Err(TwitchErr::Auth(msg));
            }
            if data.get("data").is_none() || data["data"].is_null() {
                return Err(TwitchErr::Api(msg));
            }
        }
        Ok(data)
    }

    pub async fn gql_persisted(&self, key: &str, variables: Value) -> Result<Value, TwitchErr> {
        let (op, hash) = gql_hash(key);
        self.gql_post(json!({
            "operationName": op,
            "extensions": { "persistedQuery": { "version": 1, "sha256Hash": hash } },
            "variables": variables,
        })).await
    }

    pub async fn gql_raw(&self, query: &str, variables: Option<Value>) -> Result<Value, TwitchErr> {
        let mut p = json!({ "query": query });
        if let Some(v) = variables {
            p["variables"] = v;
        }
        self.gql_post(p).await
    }

    pub async fn get_inventory(&self) -> Result<Value, TwitchErr> {
        let res = self.gql_persisted("Inventory", json!({ "fetchRewardCampaigns": true })).await?;
        Ok(res["data"]["currentUser"]["inventory"].clone())
    }

    pub async fn get_dashboard_rewards(&self) -> Result<(Vec<Value>, Vec<Value>), TwitchErr> {
        let res = self.gql_persisted("Campaigns", json!({ "fetchRewardCampaigns": true })).await?;
        let cu = &res["data"]["currentUser"];
        let drops = cu["dropCampaigns"].as_array().cloned().unwrap_or_default();
        let rewards = res["data"]["rewardCampaignsAvailableToUser"].as_array().cloned().unwrap_or_default();
        Ok((drops, rewards))
    }

    pub async fn get_reward_campaigns_rich(&self) -> Result<Vec<Value>, TwitchErr> {
        let q = "query { rewardCampaignsAvailableToUser { id name image { image4xURL image2xURL image1xURL } rewards { id name thumbnailImage { image4xURL image2xURL image1xURL } } game { displayName boxArtURL } unlockRequirements { minuteWatchedGoal subsGoal } endsAt } }";
        let res = self.gql_post(json!({ "query": q })).await?;
        Ok(res["data"]["rewardCampaignsAvailableToUser"].as_array().cloned().unwrap_or_default())
    }

    pub async fn get_available_drops(&self, channel_id: &str) -> Result<Vec<Value>, TwitchErr> {
        let res = self.gql_persisted("AvailableDrops", json!({ "channelID": channel_id })).await?;
        Ok(res["data"]["channel"]["viewerDropCampaigns"].as_array().cloned().unwrap_or_default())
    }

    pub async fn get_user_profile(&self, login: &str) -> Option<(String, String)> {
        let q = r#"query($login: String!) {
            user(login: $login) {
                displayName
                profileImageURL(width: 150)
            }
        }"#;
        let res = self.gql_raw(q, Some(json!({ "login": login.to_lowercase() }))).await.ok()?;
        let u = &res["data"]["user"];
        if u.is_null() {
            return None;
        }
        let disp = u["displayName"].as_str().unwrap_or(login).to_string();
        let avatar = u["profileImageURL"].as_str().unwrap_or("").to_string();
        Some((disp, avatar))
    }

    pub async fn get_stream_info(&self, login: &str) -> Result<Option<StreamInfo>, TwitchErr> {
        let res = self.gql_persisted("GetStreamInfo", json!({ "channel": login.to_lowercase() })).await?;
        let user = &res["data"]["user"];
        let stream = &user["stream"];
        if user.is_null() || stream.is_null() {
            return Ok(None);
        }
        let game = &stream["game"];
        Ok(Some(StreamInfo {
            channel_id: user["id"].as_str().unwrap_or("").to_string(),
            login: user["login"].as_str().unwrap_or(login).to_string(),
            display_name: user["displayName"].as_str().unwrap_or(login).to_string(),
            broadcast_id: stream["id"].as_str().unwrap_or("").to_string(),
            game_name: game["name"].as_str().unwrap_or("").to_string(),
            game_id: game["id"].as_str().unwrap_or("").to_string(),
            viewer_count: stream["viewersCount"].as_u64().unwrap_or(0),
        }))
    }

    pub async fn get_game_live_streams(&self, game_name: &str, drops_enabled: bool, limit: usize) -> Result<Vec<StreamInfo>, TwitchErr> {
        let mut slug = game_name.to_lowercase().replace(':', "").replace('\'', "").replace(' ', "-");
        if let Ok(r_slug) = self.gql_raw("query($name: String!) { game(name: $name) { slug } }", Some(json!({ "name": game_name }))).await {
            if let Some(s) = r_slug["data"]["game"]["slug"].as_str() {
                slug = s.to_string();
            }
        }
        let opts = if drops_enabled {
            json!({ "sort": "VIEWER_COUNT", "systemFilters": ["DROPS_ENABLED"] })
        } else {
            json!({ "sort": "VIEWER_COUNT" })
        };
        let q = "query($slug: String!, $limit: Int!, $opts: GameStreamOptions) { game(slug: $slug) { id displayName streams(first: $limit, options: $opts) { edges { node { id viewersCount broadcaster { id login displayName } } } } } }";
        let res = self.gql_raw(q, Some(json!({ "slug": slug, "limit": limit, "opts": opts }))).await?;
        let edges = res["data"]["game"]["streams"]["edges"].as_array().cloned().unwrap_or_default();
        let mut out = Vec::new();
        for e in edges {
            let n = &e["node"];
            let br = &n["broadcaster"];
            if n.is_null() || br.is_null() {
                continue;
            }
            out.push(StreamInfo {
                channel_id: br["id"].as_str().unwrap_or("").to_string(),
                login: br["login"].as_str().unwrap_or("").to_string(),
                display_name: br["displayName"].as_str().unwrap_or("").to_string(),
                broadcast_id: n["id"].as_str().unwrap_or("").to_string(),
                game_name: res["data"]["game"]["displayName"].as_str().unwrap_or(game_name).to_string(),
                game_id: res["data"]["game"]["id"].as_str().unwrap_or("").to_string(),
                viewer_count: n["viewersCount"].as_u64().unwrap_or(0),
            });
        }
        Ok(out)
    }

    pub async fn discover_all_campaigns(&self, extra_logins: &[String]) -> Result<(Vec<Value>, Vec<Value>, Value), TwitchErr> {
        let ((dash_drops, rewards), inventory) = tokio::try_join!(
            self.get_dashboard_rewards(),
            self.get_inventory()
        )?;

        let mut games_map: HashMap<String, String> = HashMap::new();
        let mut cursor = Value::Null;
        for _ in 0..22 {
            let q = r#"query($after: Cursor) {
                streams(first: 30, after: $after, options: { sort: VIEWER_COUNT, systemFilters: [DROPS_ENABLED] }) {
                    edges { cursor node { broadcaster { id } game { id name } } }
                    pageInfo { hasNextPage }
                }
            }"#;
            let Ok(res) = self.gql_raw(q, Some(json!({ "after": cursor }))).await else { break };
            let st = &res["data"]["streams"];
            let edges = st["edges"].as_array().cloned().unwrap_or_default();
            if edges.is_empty() {
                break;
            }
            for e in &edges {
                let n = &e["node"];
                let gid = n["game"]["id"].as_str().unwrap_or("").to_string();
                let cid = n["broadcaster"]["id"].as_str().unwrap_or("").to_string();
                let gname_low = n["game"]["name"].as_str().unwrap_or("").to_lowercase();
                let is_non_game = matches!(
                    gname_low.as_str(),
                    "just chatting" | "irl" | "djs" | "music" | "art" | "special events" | "sports"
                    | "food & drink" | "talk shows & podcasts" | "animals, aquariums, and zoos"
                );
                if !gid.is_empty() && !cid.is_empty() && !is_non_game {
                    games_map.entry(gid).or_insert(cid);
                }
                if let Some(c) = e["cursor"].as_str() {
                    cursor = Value::String(c.to_string());
                }
            }
            if !st["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false) {
                break;
            }
        }

        let mut by_id: HashMap<String, Value> = HashMap::new();
        for c in dash_drops {
            if let Some(id) = c["id"].as_str() {
                by_id.insert(id.to_string(), c);
            }
        }
        if let Some(in_prog) = inventory["dropCampaignsInProgress"].as_array() {
            for c in in_prog {
                if c["status"].as_str() != Some("EXPIRED") {
                    if let Some(id) = c["id"].as_str() {
                        by_id.entry(id.to_string()).or_insert_with(|| c.clone());
                    }
                }
            }
        }

        let mut ch_ids: Vec<String> = games_map.into_values().collect();
        for lg in extra_logins.iter().take(6) {
            if let Ok(Some(st)) = self.get_stream_info(lg).await {
                ch_ids.push(st.channel_id);
            }
        }
        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(20));
        let mut tasks = Vec::new();
        for ch_id in ch_ids {
            let cl = self.clone();
            let sm = sem.clone();
            tasks.push(tokio::spawn(async move {
                let _p = sm.acquire().await;
                cl.get_available_drops(&ch_id).await.unwrap_or_default()
            }));
        }
        for t in tasks {
            if let Ok(camps) = t.await {
                for c in camps {
                    if let Some(id) = c["id"].as_str() {
                        by_id.entry(id.to_string()).or_insert(c);
                    }
                }
            }
        }
        Ok((by_id.into_values().collect(), rewards, inventory))
    }

    pub fn free_drops(camp: &Value) -> Vec<Value> {
        camp["timeBasedDrops"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter(|d| {
                        d["requiredMinutesWatched"].as_u64().unwrap_or(0) > 0
                            && d["requiredSubs"].as_u64().unwrap_or(0) == 0
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn is_free_campaign(camp: &Value) -> bool {
        !Self::free_drops(camp).is_empty()
    }

    pub fn is_badge_campaign(camp: &Value) -> bool {
        let name = camp["name"].as_str().unwrap_or("").to_lowercase();
        let gname = camp["game"]["name"].as_str().unwrap_or("").to_lowercase();
        if ["badge", "recap", "pokémon", "pokemon", "mega man", "trina", "rustmas", "charity", "anniversary"]
            .iter()
            .any(|k| name.contains(k))
        {
            return true;
        }
        matches!(gname.as_str(), "just chatting" | "special events" | "art" | "music" | "irl" | "")
    }

    pub async fn get_chat_badges(&self) -> Result<(Option<ChatBadgeInfo>, Vec<ChatBadgeInfo>), TwitchErr> {
        let q = r#"query {
            currentUser {
                selectedBadge { id setID version title }
                availableBadges { id setID version title }
            }
        }"#;
        let res = self.gql_raw(q, None).await?;
        let cu = &res["data"]["currentUser"];
        let parse_b = |v: &Value| -> Option<ChatBadgeInfo> {
            if v.is_null() {
                return None;
            }
            let id = v["id"].as_str().unwrap_or("").to_string();
            let set_id = v["setID"].as_str().unwrap_or("").to_string();
            let ver = v["version"].as_str().unwrap_or("1").to_string();
            let title = v["title"].as_str().unwrap_or(&set_id).to_string();
            // Twitch static CDN badge image URL by UUID (if id is UUID) or fallback
            let image_url = if id.len() >= 32 {
                format!("https://static-cdn.jtvnw.net/badges/v1/{}/3", id)
            } else {
                String::new()
            };
            Some(ChatBadgeInfo { id, set_id, version: ver, title, image_url })
        };
        let sel = parse_b(&cu["selectedBadge"]);
        let avail = cu["availableBadges"]
            .as_array()
            .map(|a| a.iter().filter_map(parse_b).collect())
            .unwrap_or_default();
        Ok((sel, avail))
    }

    pub async fn select_global_badge(&self, set_id: &str, version: &str) -> Result<(), TwitchErr> {
        let q = r#"mutation($input: SelectGlobalBadgeInput!) {
            selectGlobalBadge(input: $input) { user { id } }
        }"#;
        self.gql_raw(q, Some(json!({ "input": { "badgeSetID": set_id, "badgeSetVersion": version } }))).await?;
        Ok(())
    }

    pub async fn get_owned_badge_tokens(&self) -> Result<HashSet<String>, TwitchErr> {
        let ((_, avail), inv) = tokio::try_join!(self.get_chat_badges(), self.get_inventory())?;
        let mut toks = HashSet::new();
        for b in avail {
            if !b.title.is_empty() { toks.insert(b.title.to_lowercase()); }
            if !b.set_id.is_empty() { toks.insert(b.set_id.to_lowercase()); }
        }
        if let Some(ged) = inv["gameEventDrops"].as_array() {
            for g in ged {
                if let Some(n) = g["name"].as_str() {
                    toks.insert(n.trim().to_lowercase());
                }
            }
        }
        if let Some(in_prog) = inv["dropCampaignsInProgress"].as_array() {
            for c in in_prog {
                let free = Self::free_drops(c);
                if free.is_empty() { continue; }
                let all_cl = free.iter().all(|d| d["self"]["isClaimed"].as_bool().unwrap_or(false));
                for d in &free {
                    if !d["self"]["isClaimed"].as_bool().unwrap_or(false) { continue; }
                    if let Some(dn) = d["name"].as_str() { toks.insert(dn.trim().to_lowercase()); }
                    if let Some(edges) = d["benefitEdges"].as_array() {
                        for e in edges {
                            if let Some(bn) = e["benefit"]["name"].as_str() {
                                toks.insert(bn.trim().to_lowercase());
                            }
                        }
                    }
                }
                if all_cl {
                    if let Some(cn) = c["name"].as_str() { toks.insert(cn.trim().to_lowercase()); }
                }
            }
        }
        Ok(toks)
    }

    pub async fn claim_drop(&self, drop_instance_id: &str) -> Result<ClaimOutcome, TwitchErr> {
        let res = self.gql_persisted("ClaimDrop", json!({ "input": { "dropInstanceID": drop_instance_id } })).await?;
        let status = res["data"]["claimDropRewards"]["status"].as_str().unwrap_or("");
        Ok(match status {
            "ELIGIBLE_FOR_ALL" => ClaimOutcome::Claimed,
            "DROP_INSTANCE_ALREADY_CLAIMED" => ClaimOutcome::AlreadyClaimed,
            _ => ClaimOutcome::NotReady,
        })
    }

    pub async fn claim_channel_points(&self, login: &str) -> Result<u32, TwitchErr> {
        let res = self.gql_persisted("ChannelPointsContext", json!({ "channelLogin": login.to_lowercase() })).await?;
        let comm = &res["data"]["community"];
        let ch_id = comm["id"].as_str().unwrap_or("");
        let claim = &comm["channel"]["self"]["communityPoints"]["availableClaim"];
        let claim_id = claim["id"].as_str().unwrap_or("");
        if ch_id.is_empty() || claim_id.is_empty() {
            return Ok(0);
        }
        let c_res = self.gql_persisted("ClaimCommunityPoints", json!({ "input": { "channelID": ch_id, "claimID": claim_id } })).await?;
        Ok(c_res["data"]["claimCommunityPoints"]["currentPoints"].as_u64().unwrap_or(0) as u32)
    }

    pub async fn get_hls_playlist_url(&self, login: &str, play_session_id: &str) -> Option<String> {
        let res = self
            .gql_persisted("PlaybackAccessToken", json!({
                "isLive": true,
                "login": login.to_lowercase(),
                "isVod": false,
                "vodID": "",
                "playerType": "site",
                "platform": "web"
            }))
            .await
            .ok()?;
        let pat = &res["data"]["streamPlaybackAccessToken"];
        let val = pat["value"].as_str()?;
        let sig = pat["signature"].as_str()?;
        let master = format!(
            "https://usher.ttvnw.net/api/channel/hls/{}.m3u8?allow_source=true&allow_audio_only=true&fast_bread=true&p={}&play_session_id={}&sig={}&token={}",
            login.to_lowercase(),
            rand::random::<u32>() % 9_000_000 + 1_000_000,
            play_session_id,
            urlencoding::encode(sig),
            urlencoding::encode(val),
        );
        let body = self.http.get(&master).header("User-Agent", TWITCH_USER_AGENT).send().await.ok()?.text().await.ok()?;
        body.lines().rev().find(|l| l.starts_with("http")).map(|s| s.trim().to_string())
    }

    pub async fn send_hls_watch_tick(&self, playlist_url: &str, seen_segs: &mut std::collections::VecDeque<String>) -> bool {
        let Ok(resp) = self.http.get(playlist_url).header("User-Agent", TWITCH_USER_AGENT).send().await else {
            return false;
        };
        if !resp.status().is_success() {
            return false;
        }
        let Ok(txt) = resp.text().await else { return false };
        let Some(seg) = txt.lines().rev().find(|l| !l.trim().is_empty() && !l.starts_with('#')) else {
            return false;
        };
        let seg_url = if seg.starts_with("http") {
            seg.trim().to_string()
        } else {
            format!("{}/{}", playlist_url.rsplit_once('/').map(|(b, _)| b).unwrap_or(""), seg.trim())
        };
        if seen_segs.iter().any(|s| s == &seg_url) {
            return true;
        }
        let Ok(seg_resp) = self
            .http
            .get(&seg_url)
            .header("User-Agent", TWITCH_USER_AGENT)
            .header("Origin", "https://www.twitch.tv")
            .header("Referer", "https://www.twitch.tv/")
            .send()
            .await
        else {
            return false;
        };
        let ok = seg_resp.status().is_success();
        if ok {
            let _ = seg_resp.bytes().await;
            seen_segs.push_back(seg_url);
            while seen_segs.len() > 10 {
                seen_segs.pop_front();
            }
        }
        ok
    }

    pub async fn send_spade_event(
        &self,
        event_name: &str,
        minutes_logged: Option<u32>,
        play_session_id: &str,
        user_id: &str,
        channel_id: &str,
        channel_login: &str,
        broadcast_id: &str,
        game_name: &str,
        game_id: &str,
    ) -> bool {
        let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let mut props = json!({
            "broadcast_id": broadcast_id,
            "channel_id": channel_id,
            "channel": channel_login,
            "client_time": now_iso,
            "device_id": self.device_id,
            "game": game_name,
            "game_id": game_id,
            "hidden": false,
            "is_live": true,
            "live": true,
            "logged_in": true,
            "muted": false,
            "player": "site",
            "backend": "mediaplayer",
            "play_session_id": play_session_id,
            "user_id": user_id,
        });
        if let Some(m) = minutes_logged {
            props["minutes_logged"] = json!(m);
        }
        let events = json!([{
            "event": event_name,
            "properties": props,
        }]);
        let minified = serde_json::to_vec(&events).unwrap_or_default();
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        if gz.write_all(&minified).is_ok() {
            if let Ok(compressed) = gz.finish() {
                let encoded = base64::engine::general_purpose::STANDARD.encode(compressed);
                let q = r#"mutation SendEvents($input: SendSpadeEventsInput!) { sendSpadeEvents(input: $input) { statusCode } }"#;
                if let Ok(res) = self.gql_raw(q, Some(json!({ "input": { "data": encoded, "repository": "twilight", "encoding": "GZIP_B64" } }))).await {
                    return res["data"]["sendSpadeEvents"]["statusCode"].as_u64() == Some(204);
                }
            }
        }
        false
    }
}

pub fn group_drops_by_game(
    drops: &[Value],
    rewards: &[Value],
    inventory: &Value,
    ignored: &[String],
    flt: &str,
) -> Vec<GameDropsGroup> {
    let in_prog_map: HashMap<String, &Value> = inventory["dropCampaignsInProgress"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c["id"].as_str().map(|id| (id.to_string(), c)))
                .collect()
        })
        .unwrap_or_default();

    let mut groups: HashMap<String, GameDropsGroup> = HashMap::new();

    for c in drops {
        if c["status"].as_str() == Some("EXPIRED") {
            continue;
        }
        let is_badge = TwitchClient::is_badge_campaign(c);
        if flt == "badges" && !is_badge { continue; }
        if flt == "games" && is_badge { continue; }
        if flt == "pokemon" { continue; }

        let cid = c["id"].as_str().unwrap_or("").to_string();
        let gname = c["game"]["name"].as_str().unwrap_or("Global Twitch").to_string();
        let box_url = c["game"]["boxArtURL"].as_str().or_else(|| c["imageURL"].as_str()).unwrap_or("").to_string();
        let camp_img = c["imageURL"].as_str().unwrap_or("").to_string();
        let end_raw = c["endAt"].as_str().unwrap_or("").to_string();
        let is_free = TwitchClient::is_free_campaign(c);
        let inv = in_prog_map.get(&cid).copied();
        let mut finished = ignored.contains(&cid);

        let inv_drops: HashMap<String, &Value> = inv
            .and_then(|ic| ic["timeBasedDrops"].as_array())
            .map(|a| a.iter().filter_map(|d| d["id"].as_str().map(|id| (id.to_string(), d))).collect())
            .unwrap_or_default();

        let mut rew_items = Vec::new();
        let mut claimed_cnt = 0usize;
        let mut free_cnt = 0usize;
        for dr in c["timeBasedDrops"].as_array().into_iter().flatten() {
            let did = dr["id"].as_str().unwrap_or("");
            let dinv = inv_drops.get(did).copied().unwrap_or(dr);
            let claimed = dinv["self"]["isClaimed"].as_bool().unwrap_or(false);
            let cur_m = dinv["self"]["currentMinutesWatched"].as_u64().unwrap_or(0);
            let req_m = dr["requiredMinutesWatched"].as_u64().unwrap_or(0);
            let req_s = dr["requiredSubs"].as_u64().unwrap_or(0);
            if req_m > 0 && req_s == 0 {
                free_cnt += 1;
                if claimed { claimed_cnt += 1; }
            }
            let b_txt = if claimed {
                "Забрано".to_string()
            } else if req_s > 0 {
                format!("{} саб.", req_s)
            } else if req_m > 0 {
                if cur_m > 0 { format!("{}/{}м", cur_m, req_m) } else { format!("{} мин", req_m) }
            } else {
                "Дропс".to_string()
            };
            if let Some(edges) = dr["benefitEdges"].as_array() {
                for e in edges {
                    let b = &e["benefit"];
                    let name = b["name"].as_str().or_else(|| dr["name"].as_str()).unwrap_or("Награда").to_string();
                    let img = b["imageAssetURL"].as_str().filter(|s| !s.is_empty()).unwrap_or(if !camp_img.is_empty() { &camp_img } else { &box_url }).to_string();
                    rew_items.push(DropRewardItem { name, image_url: img, badge_text: b_txt.clone(), claimed });
                }
            }
        }
        if is_free && free_cnt > 0 && claimed_cnt == free_cnt {
            finished = true;
        }
        let in_prog = inv.is_some() && !finished;
        let key = gname.to_lowercase();
        let entry = groups.entry(key.clone()).or_insert_with(|| GameDropsGroup {
            key,
            game_name: gname,
            box_url: if !box_url.is_empty() { box_url.clone() } else { camp_img.clone() },
            camp_names: Vec::new(),
            camp_ids: Vec::new(),
            is_free: false,
            in_progress: false,
            all_claimed: true,
            end_raw: end_raw.clone(),
            rewards: Vec::new(),
        });
        if entry.box_url.is_empty() {
            entry.box_url = if !box_url.is_empty() { box_url } else { camp_img };
        }
        let cname = c["name"].as_str().unwrap_or("Дропс").to_string();
        if !entry.camp_names.contains(&cname) { entry.camp_names.push(cname); }
        if !cid.is_empty() && !entry.camp_ids.contains(&cid) { entry.camp_ids.push(cid); }
        entry.is_free |= is_free;
        entry.in_progress |= in_prog;
        entry.all_claimed &= finished;
        if !end_raw.is_empty() && (entry.end_raw.is_empty() || end_raw < entry.end_raw) {
            entry.end_raw = end_raw;
        }
        entry.rewards.extend(rew_items);
    }

    if flt == "all" || flt == "pokemon" || flt == "games" {
        for rc in rewards {
            let rname = rc["name"].as_str().unwrap_or("Награда").to_string();
            let rname_low = rname.to_lowercase();
            if flt == "pokemon" && !rname_low.contains("pok") {
                continue;
            }
            let raw_game = rc["game"]["displayName"].as_str().unwrap_or("").trim().to_string();
            if flt == "games" {
                let gl = raw_game.to_lowercase();
                let is_non_game = matches!(
                    gl.as_str(),
                    "" | "just chatting" | "special events" | "art" | "music" | "irl" | "djs"
                    | "sports" | "food & drink" | "talk shows & podcasts" | "animals, aquariums, and zoos"
                );
                if is_non_game || rname_low.contains("pok") || rname_low.contains("badge") || rname_low.contains("recap") {
                    continue;
                }
            }
            let gname = if raw_game.is_empty() { "Global Twitch".to_string() } else { raw_game };
            let first_rew = rc["rewards"].as_array().and_then(|a| a.first());
            let camp_img = rc["image"]["image4xURL"].as_str()
                .or_else(|| rc["image"]["image2xURL"].as_str())
                .or_else(|| rc["image"]["image1xURL"].as_str())
                .or_else(|| rc["imageURL"].as_str())
                .unwrap_or("")
                .to_string();
            let rew_img = first_rew
                .and_then(|r| {
                    r["thumbnailImage"]["image4xURL"].as_str()
                        .or_else(|| r["thumbnailImage"]["image2xURL"].as_str())
                        .or_else(|| r["thumbnailImage"]["image1xURL"].as_str())
                })
                .filter(|s| !s.is_empty())
                .unwrap_or("");
            let box_art = rc["game"]["boxArtURL"].as_str().unwrap_or("").replace("{width}x{height}", "285x380");
            let img = if !rew_img.is_empty() {
                rew_img.to_string()
            } else if !camp_img.is_empty() {
                camp_img.clone()
            } else {
                box_art
            };
            let display_rew_name = first_rew
                .and_then(|r| r["name"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&rname)
                .to_string();
            let mins = rc["unlockRequirements"]["minuteWatchedGoal"].as_u64().unwrap_or(0);
            let subs = rc["unlockRequirements"]["subsGoal"].as_u64().unwrap_or(0);
            let b_txt = if subs > 0 { format!("{} саб.", subs) } else if mins > 0 { format!("{} мин", mins) } else { "Ивент".to_string() };
            let key = gname.to_lowercase();
            let entry = groups.entry(key.clone()).or_insert_with(|| GameDropsGroup {
                key,
                game_name: gname,
                box_url: if !img.is_empty() { img.clone() } else { camp_img.clone() },
                camp_names: Vec::new(),
                camp_ids: Vec::new(),
                is_free: false,
                in_progress: false,
                all_claimed: false,
                end_raw: rc["endsAt"].as_str().unwrap_or("").to_string(),
                rewards: Vec::new(),
            });
            if entry.box_url.is_empty() {
                entry.box_url = if !img.is_empty() { img.clone() } else { camp_img };
            }
            entry.is_free |= subs == 0;
            if !entry.camp_names.contains(&rname) { entry.camp_names.push(rname.clone()); }
            entry.rewards.push(DropRewardItem { name: display_rew_name, image_url: img, badge_text: b_txt, claimed: false });
        }
    }

    let mut list: Vec<GameDropsGroup> = groups.into_values().collect();
    list.sort_by(|a, b| {
        (!a.is_free, a.all_claimed, if a.end_raw.is_empty() { "9999".to_string() } else { a.end_raw.clone() })
            .cmp(&(!b.is_free, b.all_claimed, if b.end_raw.is_empty() { "9999".to_string() } else { b.end_raw.clone() }))
    });
    list
}
