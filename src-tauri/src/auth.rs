use chrono::Utc;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppUser {
    pub id: String,
    pub username: String,
    pub email: String,
    pub password_hash: String,
    pub salt: String,
    pub plan: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicUser {
    pub id: String,
    pub username: String,
    pub email: String,
    pub plan: String,
    pub created_at: String,
}

impl From<&AppUser> for PublicUser {
    fn from(u: &AppUser) -> Self {
        Self {
            id: u.id.clone(),
            username: u.username.clone(),
            email: u.email.clone(),
            plan: u.plan.clone(),
            created_at: u.created_at.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UsersDb {
    pub active_user_id: Option<String>,
    pub users: Vec<AppUser>,
}

pub struct AuthManager {
    path: PathBuf,
    db: UsersDb,
}

fn hash_password(salt: &str, password: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{}:{}", salt, password).as_bytes());
    // Multiple stretching rounds for local storage safety
    let mut digest = hasher.finalize().to_vec();
    for _ in 0..2048 {
        let mut h = Sha256::new();
        h.update(&digest);
        h.update(salt.as_bytes());
        digest = h.finalize().to_vec();
    }
    digest.iter().map(|b| format!("{:02x}", b)).collect()
}

fn gen_hex(bytes: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..bytes)
        .map(|_| format!("{:02x}", rng.gen::<u8>()))
        .collect()
}

impl AuthManager {
    pub fn load(data_dir: &PathBuf) -> Self {
        let path = data_dir.join("users.json");
        let db = if path.exists() {
            fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str::<UsersDb>(&s).ok())
                .unwrap_or_default()
        } else {
            UsersDb::default()
        };
        Self { path, db }
    }

    fn save(&self) {
        if let Some(p) = self.path.parent() {
            let _ = fs::create_dir_all(p);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.db) {
            let _ = fs::write(&self.path, json);
        }
    }

    pub fn current_user(&self) -> Option<PublicUser> {
        let uid = self.db.active_user_id.as_ref()?;
        self.db
            .users
            .iter()
            .find(|u| &u.id == uid)
            .map(PublicUser::from)
    }

    pub fn register(
        &mut self,
        username: &str,
        email: &str,
        password: &str,
    ) -> Result<PublicUser, String> {
        let uname = username.trim();
        let mail = email.trim().to_lowercase();
        if uname.len() < 3 || uname.len() > 24 {
            return Err("Имя пользователя должно быть от 3 до 24 символов".into());
        }
        if !mail.contains('@') || !mail.contains('.') || mail.len() < 5 {
            return Err("Укажи корректный email".into());
        }
        if password.len() < 6 {
            return Err("Пароль должен содержать минимум 6 символов".into());
        }
        if self
            .db
            .users
            .iter()
            .any(|u| u.email == mail || u.username.eq_ignore_ascii_case(uname))
        {
            return Err("Пользователь с таким именем или email уже существует".into());
        }

        let salt = gen_hex(16);
        let user = AppUser {
            id: gen_hex(12),
            username: uname.to_string(),
            email: mail,
            password_hash: hash_password(&salt, password),
            salt,
            plan: "PRO".to_string(),
            created_at: Utc::now().to_rfc3339(),
        };
        let pub_u = PublicUser::from(&user);
        self.db.active_user_id = Some(user.id.clone());
        self.db.users.push(user);
        self.save();
        Ok(pub_u)
    }

    pub fn login(&mut self, identity: &str, password: &str) -> Result<PublicUser, String> {
        let id_clean = identity.trim().to_lowercase();
        if id_clean.is_empty() || password.is_empty() {
            return Err("Заполни логин/email и пароль".into());
        }
        let found = self
            .db
            .users
            .iter()
            .find(|u| u.email == id_clean || u.username.to_lowercase() == id_clean)
            .cloned()
            .ok_or_else(|| "Неверный логин или пароль".to_string())?;

        if hash_password(&found.salt, password) != found.password_hash {
            return Err("Неверный логин или пароль".into());
        }
        self.db.active_user_id = Some(found.id.clone());
        self.save();
        Ok(PublicUser::from(&found))
    }

    pub fn logout(&mut self) {
        self.db.active_user_id = None;
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_register_login_logout_flow() {
        let dir = std::env::temp_dir().join(format!("bt_auth_test_{}", rand::random::<u32>()));
        let _ = fs::create_dir_all(&dir);
        let mut mgr = AuthManager::load(&dir);
        assert!(mgr.current_user().is_none());

        let u = mgr.register("Tester", "tester@example.com", "secret123").unwrap();
        assert_eq!(u.username, "Tester");
        assert_eq!(mgr.current_user().unwrap().email, "tester@example.com");

        mgr.logout();
        assert!(mgr.current_user().is_none());
        assert!(mgr.login("tester", "wrong").is_err());
        assert_eq!(mgr.login("tester@example.com", "secret123").unwrap().username, "Tester");
        let _ = fs::remove_dir_all(&dir);
    }
}
