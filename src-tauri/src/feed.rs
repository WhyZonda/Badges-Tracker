use chrono::{DateTime, FixedOffset, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, OnceLock};
use tokio::sync::RwLock;

static RE_BADGE_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"endAt:"([^"]+)"[^}]*?groupName:"([^"]*)"[^}]*?imageUrl4x:"([^"]+)"[^}]*?slug:"([^"]+)"[^}]*?title:"([^"]+)""#).unwrap()
});
static RE_REQ_MINS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"requiredMinutes:(\d+)").unwrap());
static RE_REQ_SUBS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"requiredSubs:(\d+)").unwrap());
static RE_GAME_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"gameName:"([^"]*)""#).unwrap());
static RE_BADGE_CNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(\d+\s*знач\w*\)").unwrap());

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BadgeIcon {
    pub name: String,
    pub image_url: String,
    #[serde(default)]
    pub owned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BadgePost {
    pub post_id: i64,
    pub url: String,
    pub published_at: String,
    pub kind: String, // "free" | "pokemon"
    pub title: String,
    pub how_to: String,
    pub until: String,
    pub keywords: Vec<String>,
    pub image_urls: Vec<String>,
    pub badge_icons: Vec<BadgeIcon>,
    pub accent_color: String,
    pub owned: bool,
    #[serde(default)]
    pub required_minutes: u32,
}

const POKEMON_EVO_ORDER: &[&str] = &[
    "piplup", "prinplup", "empoleon",
    "bulbasaur", "ivysaur", "venusaur",
    "charmander", "charmeleon", "charizard",
    "squirtle", "wartortle", "blastoise",
    "gastly", "haunter", "gengar",
    "pikachu",
    "munchlax", "snorlax",
    "psyduck", "golduck",
    "slowpoke", "slowbro",
];

fn sort_pokemon_icons(icons: &mut [BadgeIcon]) {
    icons.sort_by_key(|ic| {
        let low = ic.name.trim().to_lowercase();
        POKEMON_EVO_ORDER
            .iter()
            .position(|&p| low == p || low.contains(p))
            .unwrap_or(999)
    });
}

pub fn is_icon_owned(name: &str, owned_tokens: &HashSet<String>) -> bool {
    let low = name.trim().to_lowercase();
    if low.chars().count() < 3 || owned_tokens.is_empty() {
        return false;
    }
    owned_tokens
        .iter()
        .any(|tok| tok == &low || (low.chars().count() >= 5 && (tok.contains(&low) || low.contains(tok))))
}

#[derive(Clone, Serialize, Deserialize)]
struct BadgeDetail {
    required_minutes: u32,
    required_subs: u32,
    game_name: String,
}

static DETAIL_CACHE: OnceLock<RwLock<HashMap<String, BadgeDetail>>> = OnceLock::new();
static COLOR_CACHE: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
static PLAIN_HTTP: OnceLock<reqwest::Client> = OnceLock::new();

fn plain_http_client() -> &'static reqwest::Client {
    PLAIN_HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .http1_only()
            .no_gzip()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

async fn fetch_plain_text(http: &reqwest::Client, url: &str) -> Result<String, String> {
    let ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
    for client in [plain_http_client(), http] {
        if let Ok(resp) = client
            .get(url)
            .header("User-Agent", ua)
            .header("Accept", "text/html,application/json,*/*")
            .header("Accept-Encoding", "identity")
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(bytes) = resp.bytes().await {
                    let s = String::from_utf8_lossy(&bytes).into_owned();
                    if !s.is_empty() {
                        return Ok(s);
                    }
                }
            }
        }
    }
    Err(format!("Не удалось загрузить {}", url))
}

fn stable_post_id(slug: &str) -> i64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in slug.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    ((h & 0x7fff_ffff) as i64).max(1)
}

fn format_until_msk(end_at: &str) -> (String, bool) {
    let Ok(dt) = DateTime::parse_from_rfc3339(end_at) else {
        return ("Активно сейчас".into(), false);
    };
    let msk = FixedOffset::east_opt(3 * 3600).unwrap();
    let now_msk = Utc::now().with_timezone(&msk);
    let end_msk = dt.with_timezone(&msk);
    if end_msk < now_msk {
        return (String::new(), true);
    }
    (format!("до {} МСК", end_msk.format("%d.%m, %H:%M")), false)
}

pub fn is_post_owned(post: &BadgePost, owned_tokens: &HashSet<String>) -> bool {
    if owned_tokens.is_empty() {
        return false;
    }
    let low_t = post.title.to_lowercase();
    if low_t.contains("twitch recap") {
        return owned_tokens.iter().any(|t| t.contains("recap") && t.contains("gold"));
    }
    if post.kind == "pokemon" {
        return owned_tokens.iter().any(|t| t.contains("empoleon"));
    }
    let mut cands = Vec::new();
    let t_clean = RE_BADGE_CNT.replace_all(&post.title, "").trim().to_lowercase();
    if t_clean.chars().count() >= 4 {
        cands.push(t_clean);
    }
    if low_t.contains("red dragon") { cands.push("red dragon".into()); }
    if low_t.contains("arc raiders") { cands.push("arc logo".into()); }
    if low_t.contains("prayer icon") { cands.push("prayer icon".into()); }
    if low_t.contains("quest icon") { cands.push("quest icon".into()); }
    if low_t.contains("warframe") { cands.push("xenoflora".into()); }
    if low_t.contains("apex") { cands.push("apex sigil".into()); }

    for ic in &post.badge_icons {
        let name = ic.name.trim().to_lowercase();
        if name.chars().count() >= 4 {
            cands.push(name);
        }
    }
    for kw in &post.keywords {
        let k = kw.trim().to_lowercase();
        if k.chars().count() >= 4 {
            cands.push(k);
        }
    }

    for cand in cands {
        for tok in owned_tokens {
            if tok == &cand || (cand.chars().count() >= 5 && (tok.contains(&cand) || cand.contains(tok))) {
                return true;
            }
        }
    }
    false
}

async fn fetch_badge_detail(http: &reqwest::Client, slug: &str) -> Option<BadgeDetail> {
    let cache = DETAIL_CACHE.get_or_init(|| {
        let mut init = HashMap::new();
        let path = crate::state::resolve_data_dir().join("badge_details_cache.json");
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<HashMap<String, BadgeDetail>>(&raw) {
                init = parsed;
            }
        }
        RwLock::new(init)
    });
    if let Some(hit) = cache.read().await.get(slug).cloned() {
        return Some(hit);
    }
    let url = format!("https://dropsalerts.com/badges/{}", slug);
    let body = fetch_plain_text(http, &url).await.ok()?;

    // Locate the object block containing slug:"<slug>"
    let marker = format!("slug:\"{}\"", slug);
    let idx = body.rfind(&marker)?;
    let start = idx.saturating_sub(650);
    let end = (idx + 200).min(body.len());
    let slice = &body[start..end];

    let required_minutes = RE_REQ_MINS
        .captures(slice)
        .and_then(|c| c[1].parse::<u32>().ok())
        .unwrap_or(0);
    let required_subs = RE_REQ_SUBS
        .captures(slice)
        .and_then(|c| c[1].parse::<u32>().ok())
        .unwrap_or(0);
    let game_name = RE_GAME_NAME
        .captures(slice)
        .map(|c| c[1].trim().to_string())
        .unwrap_or_default();

    let detail = BadgeDetail {
        required_minutes,
        required_subs,
        game_name,
    };
    {
        let mut w = cache.write().await;
        w.insert(slug.to_string(), detail.clone());
        if let Ok(json) = serde_json::to_string(&*w) {
            let path = crate::state::resolve_data_dir().join("badge_details_cache.json");
            let _ = std::fs::write(path, json);
        }
    }
    Some(detail)
}

async fn fetch_from_sunkwi_fallback(http: &reqwest::Client) -> Result<Vec<BadgePost>, String> {
    let raw = fetch_plain_text(http, "https://drops.sunkwi.com/api/twitch/badges").await?;
    let val: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let arr = val["badges"]
        .as_array()
        .ok_or_else(|| "Пустой ответ резервной базы".to_string())?;

    let mut posts = Vec::new();
    let mut poke_icons = Vec::new();
    let mut poke_until = String::new();
    let mut poke_kws: Vec<String> = vec!["pokemon".into(), "pokémon".into(), "piplup".into(), "just chatting".into()];

    for b in arr {
        let Some(req) = b["requirement"].as_object() else { continue };
        let subs = req.get("requiredSubs").and_then(|v| v.as_u64()).unwrap_or(0);
        let mins = req.get("requiredMinutes").and_then(|v| v.as_u64()).unwrap_or(0);
        if subs > 0 || mins == 0 {
            continue;
        }
        let end_at = req.get("endAt").and_then(|v| v.as_str()).unwrap_or("");
        let (until, expired) = if end_at.is_empty() {
            ("Активно сейчас".to_string(), false)
        } else {
            format_until_msk(end_at)
        };
        if expired {
            continue;
        }
        let slug = b["setId"].as_str().unwrap_or("").trim().to_string();
        let title = b["title"].as_str().unwrap_or(&slug).trim().to_string();
        let img = b["imageUrl4x"].as_str().unwrap_or("").trim().to_string();
        if slug.is_empty() || img.is_empty() {
            continue;
        }
        let game = req.get("gameName").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let game_low = game.to_lowercase();
        let is_pokemon = game_low.contains("pokémon")
            || game_low.contains("pokemon")
            || matches!(slug.as_str(), "piplup" | "prinplup" | "empoleon");
        if is_pokemon {
            poke_icons.push(BadgeIcon { name: title.clone(), image_url: img, owned: false });
            poke_kws.push(title.to_lowercase());
            if poke_until.is_empty() { poke_until = until; }
            continue;
        }
        let how_to = if !game.is_empty() {
            format!("Смотреть {} · {} мин", game, mins)
        } else {
            format!("Смотреть трансляцию · {} мин", mins)
        };
        let mut kws = vec![title.to_lowercase(), slug.replace('-', " ")];
        if !game.is_empty() { kws.push(game_low); }
        let mut seen = HashSet::new();
        kws.retain(|k| k.chars().count() >= 3 && seen.insert(k.clone()));
        posts.push(BadgePost {
            post_id: stable_post_id(&slug),
            url: format!("https://dropsalerts.com/badges/{}", slug),
            published_at: String::new(),
            kind: "free".into(),
            title: title.clone(),
            how_to,
            until,
            keywords: kws,
            image_urls: vec![img.clone()],
            badge_icons: vec![BadgeIcon { name: title, image_url: img, owned: false }],
            accent_color: "#6366f1".into(),
            owned: false,
            required_minutes: mins as u32,
        });
    }
    if !poke_icons.is_empty() {
        sort_pokemon_icons(&mut poke_icons);
        let mut seen = HashSet::new();
        poke_kws.retain(|k| k.chars().count() >= 3 && seen.insert(k.clone()));
        posts.push(BadgePost {
            post_id: stable_post_id("pokemon-evolution"),
            url: "https://dropsalerts.com/badges/piplup".into(),
            published_at: String::new(),
            kind: "pokemon".into(),
            title: format!("Эволюция покемонов ({} знач.)", poke_icons.len()),
            how_to: "Just Chatting · 20 мин/день (улучшаемый значок)".into(),
            until: poke_until,
            keywords: poke_kws,
            image_urls: poke_icons.iter().map(|i| i.image_url.clone()).collect(),
            badge_icons: poke_icons,
            accent_color: "#38bdf8".into(),
            owned: false,
            required_minutes: 20,
        });
    }
    if posts.is_empty() {
        return Err("Резервная база не вернула активных значков".into());
    }
    Ok(posts)
}

static RE_OBJ_MINS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(\d+)\s*(min|minute|minutes|hour|hours|hr|hrs)").unwrap());

fn extract_categories_str(cat_val: &serde_json::Value) -> (String, Vec<String>) {
    if let Some(s) = cat_val.as_str() {
        let t = s.trim().to_string();
        let list = if t.is_empty() { Vec::new() } else { vec![t.clone()] };
        return (t, list);
    }
    if let Some(arr) = cat_val.as_array() {
        let list: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
        let first = list
            .iter()
            .find(|c| !matches!(c.to_lowercase().as_str(), "just chatting" | "special events" | "irl" | "djs" | "art"))
            .or_else(|| list.first())
            .cloned()
            .unwrap_or_default();
        return (first, list);
    }
    (String::new(), Vec::new())
}

fn parse_objective_minutes(obj: &str) -> Option<u32> {
    let cap = RE_OBJ_MINS.captures(obj)?;
    let num = cap[1].parse::<u32>().ok()?;
    let unit = cap[2].to_lowercase();
    if unit.starts_with('h') {
        Some(num * 60)
    } else {
        Some(num)
    }
}

async fn fetch_from_badges_news(http: &reqwest::Client) -> Result<Vec<BadgePost>, String> {
    let raw = fetch_plain_text(http, "https://badges.news/data/badges-public.json").await?;
    let val: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let arr = val["badges"]
        .as_array()
        .ok_or_else(|| "Пустой ответ badges.news".to_string())?;

    let mut posts = Vec::new();
    let mut poke_icons = Vec::new();
    let mut poke_until = String::new();
    let mut poke_kws: Vec<String> = vec!["pokemon".into(), "pokémon".into(), "piplup".into(), "just chatting".into()];
    let mut recap_icons = Vec::new();
    let mut recap_until = String::new();

    for b in arr {
        let status = b["status"].as_str().unwrap_or("");
        let cost = b["cost"].as_str().unwrap_or("");
        if status != "active" || cost != "free" {
            continue;
        }
        let slug = b["slug"].as_str().unwrap_or("").trim().to_string();
        let title = b["title"].as_str().unwrap_or(&slug).trim().to_string();
        let img = b["icon4x"].as_str().unwrap_or("").trim().to_string();
        if slug.is_empty() || img.is_empty() {
            continue;
        }
        let end_iso = b["endIso"].as_str().unwrap_or("");
        let (until, expired) = if end_iso.is_empty() {
            ("Активно сейчас".to_string(), false)
        } else {
            format_until_msk(end_iso)
        };
        if expired {
            continue;
        }

        let (game, all_cats) = extract_categories_str(&b["categories"]);
        let title_low = title.to_lowercase();
        let all_cats_low = all_cats.join(" ").to_lowercase();

        let is_pokemon = all_cats_low.contains("pokémon")
            || all_cats_low.contains("pokemon")
            || matches!(
                slug.as_str(),
                "piplup" | "prinplup" | "empoleon" | "pikachu" | "charmeleon" | "wartortle"
                | "ivysaur" | "charizard" | "blastoise" | "venusaur" | "haunter" | "gengar"
                | "munchlax" | "psyduck" | "slowpoke" | "golduck" | "slowbro" | "snorlax"
            );
        if is_pokemon {
            poke_icons.push(BadgeIcon { name: title.clone(), image_url: img, owned: false });
            poke_kws.push(title_low);
            if poke_until.is_empty() { poke_until = until; }
            continue;
        }

        if slug.contains("recap") || title_low.contains("recap") {
            recap_icons.push(BadgeIcon { name: title.clone(), image_url: img, owned: false });
            if recap_until.is_empty() { recap_until = until; }
            continue;
        }

        let obj_text = if let Some(s) = b["objectives"].as_str() {
            s.to_string()
        } else if let Some(arr) = b["objectives"].as_array() {
            arr.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(" ")
        } else {
            String::new()
        };
        let desc_text = b["description"].as_str().unwrap_or("");
        let mins = parse_objective_minutes(&obj_text).or_else(|| parse_objective_minutes(desc_text));
        let how_to = match (game.is_empty(), mins) {
            (false, Some(m)) => format!("Смотреть {} · {} мин", game, m),
            (true, Some(m)) => format!("Смотреть трансляцию · {} мин", m),
            (false, None) => format!("Смотреть {}", game),
            (true, None) => "Смотреть подходящую трансляцию".to_string(),
        };

        let mut kws = vec![title_low, slug.replace('-', " ")];
        for c in &all_cats {
            kws.push(c.to_lowercase());
        }
        let mut seen = HashSet::new();
        kws.retain(|k| k.chars().count() >= 3 && seen.insert(k.clone()));

        posts.push(BadgePost {
            post_id: stable_post_id(&slug),
            url: b["url"].as_str().unwrap_or("https://badges.news/").to_string(),
            published_at: String::new(),
            kind: "free".into(),
            title: title.clone(),
            how_to,
            until,
            keywords: kws,
            image_urls: vec![img.clone()],
            badge_icons: vec![BadgeIcon { name: title, image_url: img, owned: false }],
            accent_color: "#6366f1".into(),
            owned: false,
            required_minutes: mins.unwrap_or(0),
        });
    }

    if !recap_icons.is_empty() {
        posts.push(BadgePost {
            post_id: stable_post_id("twitch-recap"),
            url: "https://badges.news/badge/gold-recap/".into(),
            published_at: String::new(),
            kind: "free".into(),
            title: format!("Twitch Recap ({} знач.)", recap_icons.len()),
            how_to: "Смотреть любую трансляцию на Twitch".into(),
            until: recap_until,
            keywords: vec!["twitch recap".into(), "annual recap".into(), "recap".into()],
            image_urls: recap_icons.iter().map(|i| i.image_url.clone()).collect(),
            badge_icons: recap_icons,
            accent_color: "#a855f7".into(),
            owned: false,
            required_minutes: 0,
        });
    }

    if !poke_icons.is_empty() {
        sort_pokemon_icons(&mut poke_icons);
        let mut seen = HashSet::new();
        poke_kws.retain(|k| k.chars().count() >= 3 && seen.insert(k.clone()));
        posts.push(BadgePost {
            post_id: stable_post_id("pokemon-evolution"),
            url: "https://badges.news/badge/piplup/".into(),
            published_at: String::new(),
            kind: "pokemon".into(),
            title: format!("Эволюция покемонов ({} знач.)", poke_icons.len()),
            how_to: "Just Chatting · 20 мин/день (улучшаемый значок)".into(),
            until: poke_until,
            keywords: poke_kws,
            image_urls: poke_icons.iter().map(|i| i.image_url.clone()).collect(),
            badge_icons: poke_icons,
            accent_color: "#38bdf8".into(),
            owned: false,
            required_minutes: 20,
        });
    }

    if posts.is_empty() {
        return Err("В badges.news не найдено активных значков".into());
    }

    let mut color_tasks = Vec::new();
    for (idx, p) in posts.iter().enumerate() {
        if let Some(u) = p.badge_icons.first().map(|i| i.image_url.clone()) {
            let h = http.clone();
            color_tasks.push(tokio::spawn(async move {
                (idx, sample_badge_accent_color(&h, &u).await)
            }));
        }
    }
    for task in color_tasks {
        if let Ok((idx, Some(hex))) = task.await {
            if let Some(p) = posts.get_mut(idx) {
                p.accent_color = hex;
            }
        }
    }
    Ok(posts)
}

pub async fn fetch_free_badge_posts(http: &reqwest::Client) -> Result<Vec<BadgePost>, String> {
    let cache_path = crate::state::resolve_data_dir().join("badges_feed_cache.json");
    let primary_res = fetch_from_badges_news(http).await;
    let posts = match primary_res {
        Ok(p) if !p.is_empty() => p,
        primary_err => match fetch_from_dropsalerts(http).await {
            Ok(p) if !p.is_empty() => p,
            _ => match fetch_from_sunkwi_fallback(http).await {
                Ok(p) if !p.is_empty() => p,
                _ => {
                    if let Ok(raw) = std::fs::read_to_string(&cache_path) {
                        if let Ok(cached) = serde_json::from_str::<Vec<BadgePost>>(&raw) {
                            if !cached.is_empty() {
                                return Ok(cached);
                            }
                        }
                    }
                    return Err(primary_err.err().unwrap_or_else(|| "Не удалось загрузить базу значков".into()));
                }
            },
        },
    };
    if let Ok(json) = serde_json::to_string(&posts) {
        let _ = std::fs::write(&cache_path, json);
    }
    Ok(posts)
}

async fn fetch_from_dropsalerts(http: &reqwest::Client) -> Result<Vec<BadgePost>, String> {
    let body = fetch_plain_text(http, "https://dropsalerts.com/badges")
        .await
        .map_err(|e| format!("Не удалось загрузить базу значков: {}", e))?;

    struct RawItem {
        end_at: String,
        group_name: String,
        image_url: String,
        slug: String,
        title: String,
    }

    let mut seen_slugs = HashSet::new();
    let mut items = Vec::new();
    for cap in RE_BADGE_ITEM.captures_iter(&body) {
        let slug = cap[4].trim().to_string();
        if slug.is_empty() || !seen_slugs.insert(slug.clone()) {
            continue;
        }
        let end_at = cap[1].trim().to_string();
        let (_, expired) = format_until_msk(&end_at);
        if expired {
            continue;
        }
        items.push(RawItem {
            end_at,
            group_name: cap[2].trim().to_string(),
            image_url: cap[3].trim().to_string(),
            slug,
            title: cap[5].trim().to_string(),
        });
    }

    if items.is_empty() {
        return Err("База значков вернула пустой список".into());
    }

    // Fetch per-badge requirements in parallel (cached in memory after first load)
    let mut detail_tasks = Vec::with_capacity(items.len());
    for it in &items {
        let h = http.clone();
        let sl = it.slug.clone();
        detail_tasks.push(tokio::spawn(async move {
            (sl.clone(), fetch_badge_detail(&h, &sl).await)
        }));
    }
    let mut details: HashMap<String, BadgeDetail> = HashMap::new();
    for t in detail_tasks {
        if let Ok((sl, Some(d))) = t.await {
            details.insert(sl, d);
        }
    }

    let mut posts: Vec<BadgePost> = Vec::new();
    let mut poke_icons: Vec<BadgeIcon> = Vec::new();
    let mut poke_until = String::new();
    let mut poke_kws: Vec<String> = vec!["pokemon".into(), "pokémon".into(), "piplup".into(), "just chatting".into()];

    for it in items {
        let Some(det) = details.get(&it.slug) else {
            continue;
        };
        // Keep only free watch-time badges (no paid subscriptions required)
        if det.required_subs > 0 || det.required_minutes == 0 {
            continue;
        }

        let game = if !det.game_name.is_empty() {
            det.game_name.clone()
        } else {
            it.group_name.clone()
        };
        let game_low = game.to_lowercase();
        let is_pokemon = game_low.contains("pokémon")
            || game_low.contains("pokemon")
            || matches!(it.slug.as_str(), "piplup" | "prinplup" | "empoleon");

        if is_pokemon {
            poke_icons.push(BadgeIcon {
                name: it.title.clone(),
                image_url: it.image_url.clone(),
                owned: false,
            });
            poke_kws.push(it.title.to_lowercase());
            if poke_until.is_empty() {
                poke_until = format_until_msk(&it.end_at).0;
            }
            continue;
        }
        let (until, _) = format_until_msk(&it.end_at);
        let how_to = if !game.is_empty() && game != "Special Events" {
            format!("Смотреть {} · {} мин", game, det.required_minutes)
        } else {
            format!("Смотреть трансляцию · {} мин", det.required_minutes)
        };

        let mut kws = Vec::new();
        kws.push(it.title.to_lowercase());
        kws.push(it.slug.replace('-', " "));
        if !game.is_empty() && game != "Special Events" {
            kws.push(game.to_lowercase());
        }
        let mut kw_seen = HashSet::new();
        kws.retain(|k| k.chars().count() >= 3 && kw_seen.insert(k.clone()));

        posts.push(BadgePost {
            post_id: stable_post_id(&it.slug),
            url: format!("https://dropsalerts.com/badges/{}", it.slug),
            published_at: String::new(),
            kind: "free".into(),
            title: it.title.clone(),
            how_to,
            until,
            keywords: kws,
            image_urls: vec![it.image_url.clone()],
            badge_icons: vec![BadgeIcon {
                name: it.title,
                image_url: it.image_url,
                owned: false,
            }],
            accent_color: "#6366f1".into(),
            owned: false,
            required_minutes: det.required_minutes,
        });
    }

    if !poke_icons.is_empty() {
        sort_pokemon_icons(&mut poke_icons);
        let mut kw_seen = HashSet::new();
        poke_kws.retain(|k| k.chars().count() >= 3 && kw_seen.insert(k.clone()));
        posts.push(BadgePost {
            post_id: stable_post_id("pokemon-evolution"),
            url: "https://dropsalerts.com/badges/piplup".into(),
            published_at: String::new(),
            kind: "pokemon".into(),
            title: format!("Эволюция покемонов ({} знач.)", poke_icons.len()),
            how_to: "Just Chatting · 20 мин/день (улучшаемый значок)".into(),
            until: poke_until,
            keywords: poke_kws,
            image_urls: poke_icons.iter().map(|i| i.image_url.clone()).collect(),
            badge_icons: poke_icons,
            accent_color: "#38bdf8".into(),
            owned: false,
            required_minutes: 20,
        });
    }

    let mut color_tasks = Vec::new();
    for (idx, p) in posts.iter().enumerate() {
        if let Some(u) = p.badge_icons.first().map(|i| i.image_url.clone()) {
            let h = http.clone();
            color_tasks.push(tokio::spawn(async move {
                (idx, sample_badge_accent_color(&h, &u).await)
            }));
        }
    }
    for task in color_tasks {
        if let Ok((idx, Some(hex))) = task.await {
            if let Some(p) = posts.get_mut(idx) {
                p.accent_color = hex;
            }
        }
    }

    Ok(posts)
}

async fn sample_badge_accent_color(http: &reqwest::Client, url: &str) -> Option<String> {
    let cache = COLOR_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache.read().await.get(url).cloned() {
        return Some(hit);
    }
    let bytes = http.get(url).send().await.ok()?.bytes().await.ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (mut r_sum, mut g_sum, mut b_sum, mut weight_sum) = (0f64, 0f64, 0f64, 0f64);
    for px in img.pixels() {
        let [r, g, b, a] = px.0;
        if a < 120 {
            continue;
        }
        let max_c = r.max(g).max(b) as f64;
        let min_c = r.min(g).min(b) as f64;
        let sat = if max_c > 0.0 { (max_c - min_c) / max_c } else { 0.0 };
        let luma = 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
        if luma < 28.0 || luma > 240.0 {
            continue;
        }
        let w = 0.2 + sat * 3.0;
        r_sum += r as f64 * w;
        g_sum += g as f64 * w;
        b_sum += b as f64 * w;
        weight_sum += w;
    }
    if weight_sum <= 0.0 {
        return None;
    }
    let r = (r_sum / weight_sum).round().clamp(40.0, 235.0) as u8;
    let g = (g_sum / weight_sum).round().clamp(40.0, 235.0) as u8;
    let b = (b_sum / weight_sum).round().clamp(40.0, 235.0) as u8;
    let hex = format!("#{:02x}{:02x}{:02x}", r, g, b);
    cache.write().await.insert(url.to_string(), hex.clone());
    Some(hex)
}
