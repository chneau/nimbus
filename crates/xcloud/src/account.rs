use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::auth::{Auth, MsaToken, Offering, RP_GSSV, RP_XBOXLIVE, StreamToken, XblToken};
use crate::error::{Error, Result};

const CLOUD_UNAVAILABLE_RETRY: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredAccount {
    pub msa: MsaToken,
    #[serde(default)]
    pub gamertag: Option<String>,
    #[serde(default)]
    pub xuid: Option<String>,
}

impl StoredAccount {
    pub fn account_id(&self) -> Option<&str> {
        self.xuid
            .as_deref()
            .filter(|xuid| is_valid_account_id(xuid))
    }
}

fn is_valid_account_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn ensure_private_dir(path: &Path) -> Result<()> {
    if !path.exists() {
        std::fs::create_dir_all(path)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write_private_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn write_stored_atomic(path: &Path, stored: &StoredAccount) -> Result<()> {
    if let Some(dir) = path.parent() {
        ensure_private_dir(dir)?;
        if let Some(parent) = dir.parent()
            && parent.file_name().and_then(|name| name.to_str()) == Some("accounts")
        {
            ensure_private_dir(parent)?;
        }
    }
    let tmp = path.with_extension("json.tmp");
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&serde_json::to_vec_pretty(stored)?)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSummary {
    pub id: String,
    pub gamertag: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AccountStore {
    root: PathBuf,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct AccountIndex {
    active: Option<String>,
}

impl AccountStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn token_path(&self, id: &str) -> PathBuf {
        self.root.join(id).join("account.json")
    }

    pub fn index_path(&self) -> PathBuf {
        self.root.join("index.json")
    }

    pub fn load(&self, auth: &Auth, id: &str) -> Option<Account> {
        if !is_valid_account_id(id) {
            return None;
        }
        Account::load(auth.clone(), &self.token_path(id))
    }

    pub fn load_active(&self, auth: &Auth) -> Option<(String, Account)> {
        let id = self.read_index().active?;
        if !is_valid_account_id(&id) {
            tracing::warn!(account = %id, "ignoring invalid active account id");
            return None;
        }
        let account = self.load(auth, &id)?;
        Some((id, account))
    }

    pub fn set_active(&self, id: Option<&str>) -> Result<()> {
        if let Some(id) = id
            && !is_valid_account_id(id)
        {
            return Err(Error::Auth(format!("invalid account id: {id}")));
        }
        ensure_private_dir(&self.root)?;
        let index = AccountIndex {
            active: id.map(str::to_owned),
        };
        write_private_atomic(&self.index_path(), &serde_json::to_vec_pretty(&index)?)
    }

    fn read_index(&self) -> AccountIndex {
        let Ok(data) = std::fs::read(self.index_path()) else {
            return AccountIndex::default();
        };
        match serde_json::from_slice(&data) {
            Ok(index) => index,
            Err(error) => {
                tracing::warn!(%error, "ignoring invalid accounts index");
                AccountIndex::default()
            }
        }
    }

    pub fn list(&self) -> Vec<AccountSummary> {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut accounts = Vec::new();
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() {
                continue;
            }
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_valid_account_id(&id) {
                continue;
            }
            let Ok(data) = std::fs::read(self.token_path(&id)) else {
                continue;
            };
            let Ok(stored) = serde_json::from_slice::<StoredAccount>(&data) else {
                tracing::warn!(account = %id, "ignoring unreadable account token");
                continue;
            };
            accounts.push(AccountSummary {
                id,
                gamertag: stored.gamertag.filter(|gamertag| !gamertag.is_empty()),
            });
        }
        accounts.sort_by(|a, b| {
            a.gamertag
                .is_none()
                .cmp(&b.gamertag.is_none())
                .then_with(|| {
                    a.gamertag
                        .as_deref()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .cmp(&b.gamertag.as_deref().unwrap_or("").to_ascii_lowercase())
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        accounts
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        if !is_valid_account_id(id) {
            return Err(Error::Auth(format!("invalid account id: {id}")));
        }
        let path = self.token_path(id);
        for target in [path.clone(), path.with_extension("json.tmp")] {
            match std::fs::remove_file(&target) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if self.read_index().active.as_deref() == Some(id) {
            self.set_active(None)?;
        }
        Ok(())
    }

    pub fn migrate_legacy(&self, auth: &Auth, legacy: &Path) -> Option<(String, Account)> {
        let data = std::fs::read(legacy).ok()?;
        let stored: StoredAccount = match serde_json::from_slice(&data) {
            Ok(stored) => stored,
            Err(error) => {
                tracing::warn!(path = %legacy.display(), %error, "cannot read legacy account");
                return None;
            }
        };
        let id = stored.account_id()?.to_owned();
        let token_path = self.token_path(&id);
        let mut account = self.load(auth, &id);
        if account.is_none() {
            if let Err(error) = write_stored_atomic(&token_path, &stored) {
                tracing::warn!(path = %token_path.display(), %error, "cannot migrate legacy account");
                return None;
            }
            account = self.load(auth, &id);
        }
        let account = account?;
        if let Err(error) = std::fs::remove_file(legacy)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %legacy.display(), %error, "cannot remove legacy account");
        }
        if let Err(error) = self.set_active(Some(&id)) {
            tracing::warn!(account = %id, %error, "cannot activate migrated account");
        }
        Some((id, account))
    }
}

#[derive(Default)]
struct Cache {
    user_token: Option<XblToken>,
    gssv_xsts: Option<XblToken>,
    web_xsts: Option<XblToken>,
    xhome: Option<StreamToken>,
    xcloud: Option<(Offering, StreamToken)>,
    xcloud_unavailable: Option<Instant>,
}

pub struct Account {
    auth: Auth,
    path: Option<PathBuf>,
    stored: Mutex<StoredAccount>,
    cache: Mutex<Cache>,
}

impl Account {
    pub fn load(auth: Auth, path: &Path) -> Option<Self> {
        let data = std::fs::read(path).ok()?;
        let stored: StoredAccount = serde_json::from_slice(&data).ok()?;
        Some(Self::new(auth, Some(path.to_owned()), stored))
    }

    pub fn from_login(auth: Auth, path: Option<&Path>, msa: MsaToken) -> Result<Self> {
        let acc = Self::new(
            auth,
            path.map(Path::to_owned),
            StoredAccount {
                msa,
                gamertag: None,
                xuid: None,
            },
        );
        Ok(acc)
    }

    fn new(auth: Auth, path: Option<PathBuf>, stored: StoredAccount) -> Self {
        Self {
            auth,
            path,
            stored: Mutex::new(stored),
            cache: Mutex::new(Cache::default()),
        }
    }

    pub fn auth(&self) -> &Auth {
        &self.auth
    }

    pub async fn stored(&self) -> StoredAccount {
        self.stored.lock().await.clone()
    }

    pub fn bind(&mut self, path: PathBuf) {
        self.path = Some(path);
    }

    fn save(&self, stored: &StoredAccount) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        write_stored_atomic(path, stored)
    }

    pub async fn persist(&self) -> Result<()> {
        let stored = self.stored.lock().await.clone();
        self.save(&stored)
    }

    pub fn delete_saved(&self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        for target in [path.clone(), path.with_extension("json.tmp")] {
            match std::fs::remove_file(&target) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub async fn msa_access_token(&self) -> Result<String> {
        let mut stored = self.stored.lock().await;
        if !stored.msa.is_fresh() {
            tracing::info!("refreshing Microsoft account token");
            stored.msa = self.auth.refresh_msa(&stored.msa.refresh_token).await?;
            self.save(&stored)?;
        }
        Ok(stored.msa.access_token.clone())
    }

    async fn user_token(&self) -> Result<XblToken> {
        if let Some(t) = self
            .cache
            .lock()
            .await
            .user_token
            .clone()
            .filter(XblToken::is_fresh)
        {
            return Ok(t);
        }
        let access = self.msa_access_token().await?;
        let t = self.auth.xbl_user_token(&access).await?;
        self.cache.lock().await.user_token = Some(t.clone());
        Ok(t)
    }

    pub async fn gssv_xsts(&self) -> Result<XblToken> {
        if let Some(t) = self
            .cache
            .lock()
            .await
            .gssv_xsts
            .clone()
            .filter(XblToken::is_fresh)
        {
            return Ok(t);
        }
        let user = self.user_token().await?;
        let t = self.auth.xsts_token(&user.token, RP_GSSV).await?;
        self.cache.lock().await.gssv_xsts = Some(t.clone());
        Ok(t)
    }

    pub async fn web_xsts(&self) -> Result<XblToken> {
        if let Some(t) = self
            .cache
            .lock()
            .await
            .web_xsts
            .clone()
            .filter(XblToken::is_fresh)
        {
            return Ok(t);
        }
        let user = self.user_token().await?;
        let t = self.auth.xsts_token(&user.token, RP_XBOXLIVE).await?;
        {
            let mut stored = self.stored.lock().await;
            let changed = (t.gamertag.is_some() && stored.gamertag != t.gamertag)
                || (t.xuid.is_some() && stored.xuid != t.xuid);
            if changed {
                if t.gamertag.is_some() {
                    stored.gamertag = t.gamertag.clone();
                }
                if t.xuid.is_some() {
                    stored.xuid = t.xuid.clone();
                }
                self.save(&stored)?;
            }
        }
        self.cache.lock().await.web_xsts = Some(t.clone());
        Ok(t)
    }

    pub async fn xhome_token(&self) -> Result<StreamToken> {
        if let Some(t) = self
            .cache
            .lock()
            .await
            .xhome
            .clone()
            .filter(StreamToken::is_fresh)
        {
            return Ok(t);
        }
        let xsts = self.gssv_xsts().await?;
        let t = self.auth.gssv_login(Offering::XHome, &xsts.token).await?;
        self.cache.lock().await.xhome = Some(t.clone());
        Ok(t)
    }

    pub async fn xcloud_token(&self) -> Result<Option<(Offering, StreamToken)>> {
        let now = Instant::now();
        {
            let mut cache = self.cache.lock().await;
            if let Some((o, t)) = cache.xcloud.as_ref().filter(|(_, t)| t.is_fresh()) {
                return Ok(Some((*o, t.clone())));
            }
            if let Some(at) = cache.xcloud_unavailable {
                if now.duration_since(at) < CLOUD_UNAVAILABLE_RETRY {
                    return Ok(None);
                }
                cache.xcloud_unavailable = None;
            }
        }
        let xsts = self.gssv_xsts().await?;
        let mut unavailable = None;
        for offering in [Offering::XCloud, Offering::XCloudF2p] {
            match self.auth.gssv_login(offering, &xsts.token).await {
                Ok(t) => {
                    self.cache.lock().await.xcloud = Some((offering, t.clone()));
                    return Ok(Some((offering, t)));
                }
                Err(e) => {
                    let status = match &e {
                        Error::Http { status, .. } => *status,
                        _ => 0,
                    };
                    if status == 401 {
                        self.invalidate().await;
                        return Err(Error::ReauthRequired("xCloud login rejected".into()));
                    }
                    if status == 429 || status >= 500 {
                        return Err(e);
                    }
                    if (400..500).contains(&status) {
                        unavailable = Some(now);
                        tracing::info!(
                            offering = offering.id(),
                            status,
                            "xCloud offering unavailable"
                        );
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        if let Some(at) = unavailable {
            self.cache.lock().await.xcloud_unavailable = Some(at);
        }
        Ok(None)
    }

    pub async fn transfer_token(&self) -> Result<String> {
        self.msa_access_token().await?;
        let refresh = self.stored.lock().await.msa.refresh_token.clone();
        self.auth.transfer_token(&refresh).await
    }

    pub async fn invalidate(&self) {
        *self.cache.lock().await = Cache::default();
    }
}
