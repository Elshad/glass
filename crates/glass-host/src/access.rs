//! Magic links: one-time, short-lived codes that let a device in without the access
//! token. Opening one trades it for a guest pass, a per-device credential that works
//! until it expires or is revoked. Only SHA-256 fingerprints are stored, in a file next
//! to the token, so the CLI and the running host share it and changes apply at once.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// How long an unopened link stays valid.
pub const LINK_TTL: Duration = Duration::from_secs(15 * 60);
/// How long a pass that needs a passkey waits for one before it stops working: whoever holds
/// it first could otherwise bind their own for as long as the pass lasts.
const BIND_TTL: u64 = 15 * 60;
/// Bounds for how long the access a link grants lasts.
pub const MIN_GRANT: Duration = Duration::from_secs(5 * 60);
pub const MAX_GRANT: Duration = Duration::from_secs(30 * 24 * 3600);

/// Serializes read-modify-write within this process (the host's sessions).
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    links: Vec<Link>,
    #[serde(default)]
    passes: Vec<Pass>,
}

/// What a device let in by a link may do. Old access files (no scope) mean full guest
/// access, as before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    /// Watch only: no mouse, keyboard or gamepad.
    #[serde(default)]
    pub view_only: bool,
    /// Send and get files.
    #[serde(default = "yes")]
    pub files: bool,
    /// Copy and paste both ways.
    #[serde(default = "yes")]
    pub clipboard: bool,
    /// The person at the computer must allow each connection.
    #[serde(default)]
    pub ask: bool,
    /// The device must register a passkey when it opens the link, and use it every time.
    #[serde(default)]
    pub passkey: bool,
    /// Quick support's helper link: the "support" policy applies to it rather than
    /// "links", and the viewer shows that it's helping. Set on the link, so the running
    /// service can tell the helper's session from other guests'.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub support: bool,
    /// One app only (its bundle id): the device sees and uses that app, on a display in its
    /// own shape, and nothing else of this computer. See `crate::app_session`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

fn yes() -> bool {
    true
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            view_only: false,
            files: true,
            clipboard: true,
            ask: false,
            passkey: false,
            support: false,
            app: None,
        }
    }
}

impl Scope {
    /// "view only, no files" or "full control".
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        let app = self.app.as_deref().map(|a| format!("only {}", crate::app_session::display_name(a)));
        if let Some(app) = &app {
            parts.push(app.as_str());
        }
        if self.view_only {
            parts.push("view only");
        }
        if !self.files {
            parts.push("no files");
        }
        if !self.clipboard {
            parts.push("no clipboard");
        }
        if self.ask {
            parts.push("asks first");
        }
        if self.passkey {
            parts.push("passkey");
        }
        if parts.is_empty() {
            "full control".into()
        } else {
            parts.join(", ")
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Link {
    hash: String,
    expires: u64,
    grant_secs: u64,
    #[serde(default)]
    scope: Scope,
    /// Set when the link is first opened. Until the link expires, the same device can open it
    /// again in another browser (see [`redeem_link`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    used: Option<Used>,
    /// The `glass support` process the link belongs to: when it's gone without cleaning up
    /// (killed, crashed), the running service removes the link and its passes
    /// ([`reap_orphaned_support`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<u32>,
}

/// A link's first use: who opened it, so only the same device can reopen it.
#[derive(Serialize, Deserialize, Clone)]
struct Used {
    /// The network it was opened from (see [`network_key`]).
    network: String,
    /// The operating system ("iPhone", "Windows"…): the part of the device name after "on".
    os: String,
    /// When the first pass ends. Later browsers share it: reopening never extends access.
    pass_expires: u64,
    /// Browsers let in so far.
    devices: u8,
}

/// Browsers one link can let in (the first, and others of the same device within its time).
const LINK_DEVICES: u8 = 3;

/// The network an address belongs to: the address itself, or for IPv6 its /64 (a device's
/// privacy addresses change inside it).
fn network_key(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
    }
}

/// "Chrome on iPhone" → "iPhone".
fn os_of(device: &str) -> String {
    device.rsplit_once(" on ").map_or(device, |(_, os)| os).trim().to_lowercase()
}

impl Pass {
    /// Not expired, and not waiting too long for the passkey it needs.
    fn usable(&self, now: u64) -> bool {
        self.expires > now && !(self.scope.passkey && self.passkey.is_none() && self.created + BIND_TTL <= now)
    }
}

impl Store {
    /// A pass ended by someone's decision: the link that let it in opens for nobody again, or
    /// the same device could simply come back on it.
    fn end_pass(&mut self, i: usize) {
        let pass = self.passes.remove(i);
        if let Some(used) = pass.link.and_then(|h| self.links.iter_mut().find(|l| l.hash == h)).and_then(|l| l.used.as_mut()) {
            used.devices = LINK_DEVICES;
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Pass {
    hash: String,
    expires: u64,
    #[serde(default)]
    scope: Scope,
    /// When the link was opened (unix seconds).
    #[serde(default)]
    created: u64,
    /// What opened it, e.g. "Safari on iPad".
    #[serde(default)]
    device: String,
    /// A passkey bound to this pass (SPKI DER, base64url), once registered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    passkey: Option<Passkey>,
    /// The directory account (email) it was minted for by single sign-on or LDAP, so
    /// deprovisioning that account (SCIM) revokes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    /// The link that let it in (its hash), so ending quick support revokes exactly the
    /// helper's passes ([`revoke_link`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<String>,
    /// A pass someone here said yes to (the prompt, the owner's passkey) lasts this many
    /// seconds from each visit, not from the first: a device in use isn't locked out while
    /// nobody's here to say yes again. Unused that long, or revoked, it ends ([`renew`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    renews: Option<u64>,
}

/// A WebAuthn credential (ES256) bound to a guest pass.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Passkey {
    /// Credential id, base64url.
    pub id: String,
    /// Uncompressed P-256 point (65 bytes), base64url.
    pub public_key: String,
    /// The signature counter last seen (0 when the authenticator doesn't count).
    #[serde(default)]
    pub counter: u32,
}

/// A guest pass, as listed by `glass link --list` (never the secret itself).
#[derive(Debug, Clone, Serialize)]
pub struct PassInfo {
    /// Short id for `glass link --revoke <id>`: the start of the pass's fingerprint.
    pub id: String,
    pub expires: u64,
    pub created: u64,
    pub device: String,
    pub scope: Scope,
    pub passkey: bool,
}

/// A link to hand out: the secret code and when it stops working if unopened.
pub struct NewLink {
    pub code: String,
    pub expires: u64,
    pub grant: Duration,
    pub scope: Scope,
}

/// A guest pass for the device that opened a link.
pub struct Granted {
    pub pass: String,
    pub expires: u64,
    pub scope: Scope,
}

/// A valid pass: when it ends, what it allows, and its passkey if one is bound.
#[derive(Debug, Clone)]
pub struct Valid {
    pub id: String,
    pub expires: u64,
    pub scope: Scope,
    pub passkey: Option<Passkey>,
    /// Let in by a link (not minted for a directory account by single sign-on or LDAP).
    pub from_link: bool,
}

/// The access file that sits next to the token file.
pub fn file_for(token_file: &Path) -> PathBuf {
    token_file.with_file_name("access.json")
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A guest link (`glass link`), unless a policy turned them off.
pub fn create_link(path: &Path, grant: Duration, scope: Scope) -> Result<NewLink> {
    crate::policy::load().require("links")?;
    create_link_for(path, LINK_TTL, grant, scope)
}

/// A link that stays usable for `ttl` (quick support waits up to an hour for the helper).
pub fn create_link_for(path: &Path, ttl: Duration, grant: Duration, scope: Scope) -> Result<NewLink> {
    create_owned_link(path, ttl, grant, scope, None)
}

/// A link that goes away with process `owner` (quick support's helper link).
pub fn create_owned_link(path: &Path, ttl: Duration, grant: Duration, scope: Scope, owner: Option<u32>) -> Result<NewLink> {
    let grant = grant.clamp(MIN_GRANT, MAX_GRANT);
    let code = random_code()?;
    let expires = now() + ttl.as_secs();
    update(path, |store| {
        store.links.push(Link {
            hash: fingerprint(&code),
            expires,
            grant_secs: grant.as_secs(),
            scope: scope.clone(),
            used: None,
            owner,
        });
    })?;
    Ok(NewLink {
        code,
        expires,
        grant,
        scope,
    })
}

/// A guest pass issued directly (single sign-on), without a link.
/// A pass for a directory account (SSO, LDAP): revoked with [`revoke_account`].
pub fn grant_pass(path: &Path, grant: Duration, scope: Scope, device: &str) -> Result<Granted> {
    grant_pass_for(path, grant, scope, device, Some(device))
}

/// A pass for a device the person here let in (or the owner's passkey did): `grant` from
/// each visit ([`renew`]), until it goes unused that long or is revoked.
pub fn grant_standing_pass(path: &Path, grant: Duration, scope: Scope, device: &str) -> Result<Granted> {
    let granted = grant_pass(path, grant, scope, device)?;
    let hash = fingerprint(&granted.pass);
    update(path, |store| {
        if let Some(p) = store.passes.iter_mut().find(|p| p.hash == hash) {
            p.renews = Some(grant.clamp(MIN_GRANT, MAX_GRANT).as_secs());
        }
    })?;
    Ok(granted)
}

/// A standing pass's time isn't written again more often than this.
const RENEW_SPACING: u64 = 24 * 3600;

/// A visit with a standing pass ([`grant_standing_pass`]) starts its time over. The new
/// expiry, when it moved (at most once a day); none for any other pass, which ends when it
/// was always going to.
pub fn renew(path: &Path, pass: &str) -> Option<u64> {
    let hash = fingerprint(pass);
    let due = |p: &Pass, now: u64| p.usable(now) && crate::control::token_matches(&p.hash, &hash) && p.renews.is_some_and(|secs| p.expires + RENEW_SPACING <= now + secs);
    // Most visits change nothing: no write.
    let now = now();
    if !load(path).passes.iter().any(|p| due(p, now)) {
        return None;
    }
    let mut renewed = None;
    update(path, |store| {
        let now = self::now();
        if let Some(p) = store.passes.iter_mut().find(|p| due(p, now)) {
            p.expires = now + p.renews.unwrap_or_default();
            renewed = Some(p.expires);
        }
    })
    .ok()?;
    renewed
}

pub fn grant_pass_for(
    path: &Path,
    grant: Duration,
    scope: Scope,
    device: &str,
    account: Option<&str>,
) -> Result<Granted> {
    let grant = grant.clamp(MIN_GRANT, MAX_GRANT);
    let pass = random_code()?;
    let expires = now() + grant.as_secs();
    update(path, |store| {
        store.passes.push(Pass {
            hash: fingerprint(&pass),
            expires,
            scope: scope.clone(),
            created: now(),
            device: device.to_string(),
            passkey: None,
            account: account.map(|a| a.to_ascii_lowercase()),
            link: None,
            renews: None,
        });
    })?;
    Ok(Granted {
        pass,
        expires,
        scope,
    })
}

/// Removes every pass minted for `account`; returns how many.
pub fn revoke_account(path: &Path, account: &str) -> Result<usize> {
    let account = account.to_ascii_lowercase();
    let mut n = 0;
    update(path, |store| {
        let before = store.passes.len();
        store
            .passes
            .retain(|p| p.account.as_deref() != Some(account.as_str()));
        n = before - store.passes.len();
    })?;
    Ok(n)
}

/// Opens a link, if it's valid, and returns a new guest pass.
///
/// The first browser gets a pass for the link's grant time. Until the link expires, the same
/// device (the same network and operating system) can open it again in another browser, up to
/// [`LINK_DEVICES`] in all, and gets a pass that ends when the first one does. Anyone else,
/// and a link that needs a passkey (which belongs to one device), finds it used.
pub fn redeem_link(path: &Path, code: &str, device: &str, ip: std::net::IpAddr) -> Result<Option<Granted>> {
    let hash = fingerprint(code);
    let pass = random_code()?;
    let mut granted = None;
    update(path, |store| {
        let now = now();
        let Some(i) = store
            .links
            .iter()
            .position(|l| l.expires > now && crate::control::token_matches(&l.hash, &hash))
        else {
            return;
        };
        let link = &mut store.links[i];
        let expires = match &mut link.used {
            None => {
                let expires = now + link.grant_secs;
                link.used = Some(Used {
                    network: network_key(ip),
                    os: os_of(device),
                    pass_expires: expires,
                    devices: 1,
                });
                expires
            }
            Some(used) => {
                let again = !link.scope.passkey
                    && used.devices < LINK_DEVICES
                    && used.pass_expires > now
                    && used.network == network_key(ip)
                    && used.os == os_of(device);
                if !again {
                    return;
                }
                used.devices += 1;
                used.pass_expires
            }
        };
        let scope = link.scope.clone();
        let from = link.hash.clone();
        store.passes.push(Pass {
            hash: fingerprint(&pass),
            expires,
            scope: scope.clone(),
            created: now,
            device: device.to_string(),
            passkey: None,
            account: None,
            link: Some(from),
            renews: None,
        });
        granted = Some(Granted {
            pass: pass.clone(),
            expires,
            scope,
        });
    })?;
    Ok(granted)
}

/// An unexpired link's scope, without using it up (to apply the right policy first).
pub fn link_scope(path: &Path, code: &str) -> Option<Scope> {
    let hash = fingerprint(code);
    let now = now();
    load(path)
        .links
        .iter()
        .find(|l| l.expires > now && crate::control::token_matches(&l.hash, &hash))
        .map(|l| l.scope.clone())
}

/// When the pass stops working, if it's valid now.
pub fn pass_expiry(path: &Path, pass: &str) -> Option<u64> {
    check_pass(path, pass).map(|v| v.expires)
}

/// The pass's details, if it's valid now.
pub fn check_pass(path: &Path, pass: &str) -> Option<Valid> {
    let hash = fingerprint(pass);
    let now = now();
    load(path)
        .passes
        .iter()
        .find(|p| p.usable(now) && crate::control::token_matches(&p.hash, &hash))
        .map(|p| Valid {
            id: short_id(&p.hash),
            expires: p.expires,
            scope: p.scope.clone(),
            passkey: p.passkey.clone(),
            from_link: p.account.is_none(),
        })
}

/// Binds a passkey to a pass (only once: a pass that has one keeps it).
pub fn bind_passkey(path: &Path, pass: &str, key: Passkey) -> Result<bool> {
    let hash = fingerprint(pass);
    let mut bound = false;
    // (Past its wait, `update` has already dropped it.)
    update(path, |store| {
        if let Some(p) = store
            .passes
            .iter_mut()
            .find(|p| crate::control::token_matches(&p.hash, &hash))
            && p.passkey.is_none()
        {
            p.passkey = Some(key);
            bound = true;
        }
    })?;
    Ok(bound)
}

/// Records a passkey's new signature counter; false if it went backwards (a cloned key).
pub fn advance_passkey_counter(path: &Path, pass: &str, counter: u32) -> Result<bool> {
    let hash = fingerprint(pass);
    let mut ok = false;
    update(path, |store| {
        if let Some(k) = store
            .passes
            .iter_mut()
            .find(|p| crate::control::token_matches(&p.hash, &hash))
            .and_then(|p| p.passkey.as_mut())
        {
            // Authenticators that don't count always report 0.
            ok = counter == 0 && k.counter == 0 || counter > k.counter;
            if ok {
                k.counter = counter;
            }
        }
    })?;
    Ok(ok)
}

/// Every valid guest pass.
pub fn list(path: &Path) -> Vec<PassInfo> {
    let now = now();
    load(path)
        .passes
        .iter()
        .filter(|p| p.usable(now))
        .map(|p| PassInfo {
            id: short_id(&p.hash),
            expires: p.expires,
            created: p.created,
            device: p.device.clone(),
            scope: p.scope.clone(),
            passkey: p.passkey.is_some(),
        })
        .collect()
}

/// Removes the pass whose id starts with `id` (and its link can't let it back in); false if
/// none (or several) match.
pub fn revoke(path: &Path, id: &str) -> Result<bool> {
    let id = id.trim().to_ascii_lowercase();
    if id.len() < 4 {
        return Ok(false);
    }
    let mut removed = false;
    update(path, |store| {
        let matches: Vec<usize> = (0..store.passes.len())
            .filter(|&i| short_id(&store.passes[i].hash).starts_with(&id))
            .collect();
        if let [i] = matches[..] {
            store.end_pass(i);
            removed = true;
        }
    })?;
    Ok(removed)
}

/// The person at the computer turned this pass's holder away: it's over, not a pass to ask
/// again with.
pub fn revoke_pass(path: &Path, pass: &str) -> Result<()> {
    let hash = fingerprint(pass);
    update(path, |store| {
        if let Some(i) = store.passes.iter().position(|p| crate::control::token_matches(&p.hash, &hash)) {
            store.end_pass(i);
        }
    })
}

/// The short id of a pass (as `list` gives it).
pub fn pass_id(pass: &str) -> String {
    short_id(&fingerprint(pass))
}

/// This link opens for nobody from now on; what it already let in stays, and stays tied to it.
pub fn retire_link(path: &Path, code: &str) -> Result<()> {
    let hash = fingerprint(code);
    update(path, |store| {
        if let Some(l) = store.links.iter_mut().find(|l| l.hash == hash) {
            l.expires = 0;
        }
    })
}

/// A `glass support` session has links here, used or not.
pub fn has_owned_links(path: &Path) -> bool {
    load(path).links.iter().any(|l| l.owner.is_some())
}

/// Removes the passes the link with this code let in, and with `and_link` the link itself
/// (so nobody else can open it); returns how many passes went. Their sessions end at the
/// next guest check.
pub fn revoke_link(path: &Path, code: &str, and_link: bool) -> Result<usize> {
    let hash = fingerprint(code);
    let mut removed = 0;
    update(path, |store| {
        let before = store.passes.len();
        store.passes.retain(|p| p.link.as_deref() != Some(hash.as_str()));
        removed = before - store.passes.len();
        if and_link {
            store.links.retain(|l| l.hash != hash);
        }
    })?;
    Ok(removed)
}

/// Removes links whose owner process is gone, and the passes they let in; returns how
/// many links went. The safety net for `glass support` ending without cleaning up.
pub fn reap_orphaned_support(path: &Path, alive: impl Fn(u32) -> bool) -> Result<usize> {
    let orphaned: Vec<String> = load(path)
        .links
        .iter()
        .filter(|l| l.owner.is_some_and(|pid| !alive(pid)))
        .map(|l| l.hash.clone())
        .collect();
    if orphaned.is_empty() {
        return Ok(0);
    }
    update(path, |store| {
        store.passes.retain(|p| !p.link.as_ref().is_some_and(|h| orphaned.contains(h)));
        store.links.retain(|l| !orphaned.contains(&l.hash));
    })?;
    Ok(orphaned.len())
}

fn short_id(hash: &str) -> String {
    hash.chars().take(8).collect()
}

/// Removes every link and pass; returns how many devices lose access.
pub fn revoke_all(path: &Path) -> Result<usize> {
    let mut passes = 0;
    update(path, |store| {
        passes = store.passes.len();
        *store = Store::default();
    })?;
    Ok(passes)
}

fn load(path: &Path) -> Store {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Loads, drops whatever has expired, applies `f`, and saves atomically with mode 0600.
fn update(path: &Path, f: impl FnOnce(&mut Store)) -> Result<()> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    // Across processes too: `glass support` writes the running service's file while the
    // service redeems links in it. Released when `_lock` drops.
    let _lock = {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let file = opts.open(path.with_extension("lock"))?;
        file.lock()?;
        file
    };
    let mut store = load(path);
    let now = now();
    // A link with an owner stays, expired or not, as long as the owner is there to end it (or
    // gone, for the reaper to see): the passes it let in outlast it.
    store.links.retain(|l| l.expires > now || l.owner.is_some());
    store.passes.retain(|p| p.usable(now));
    f(&mut store);
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut file = opts.open(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(&store)?)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn random_code() -> Result<String> {
    let mut bytes = [0u8; 16];
    crate::control::getrandom(&mut bytes)?;
    Ok(hex(&bytes))
}

fn fingerprint(secret: &str) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, secret.as_bytes()).as_ref())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parses "30m", "24h", "7d", "2w" (or plain seconds).
pub fn parse_duration(s: &str) -> Result<Duration> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: u64 = num
        .parse()
        .map_err(|_| anyhow::anyhow!("expected a duration like 30m, 24h or 7d"))?;
    let secs = match unit {
        "" | "s" => n,
        "m" => n * 60,
        "h" => n * 3600,
        "d" => n * 86400,
        "w" => n * 7 * 86400,
        _ => anyhow::bail!("expected a duration like 30m, 24h or 7d"),
    };
    Ok(Duration::from_secs(secs))
}

/// "24 hours", "7 days", "30 minutes".
pub fn describe(d: Duration) -> String {
    let s = d.as_secs();
    let (n, unit) = if s >= 86400 && s.is_multiple_of(86400) {
        (s / 86400, "day")
    } else if s >= 3600 {
        ((s + 1800) / 3600, "hour")
    } else {
        (s.div_ceil(60), "minute")
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "glass-access-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("access.json")
    }

    #[test]
    fn a_standing_pass_starts_over_on_a_visit_and_no_other_does() {
        let path = temp();
        let day = 24 * 3600;
        let standing = grant_standing_pass(&path, MAX_GRANT, Scope::default(), "Glass app on Studio").unwrap();
        let plain = grant_pass(&path, MAX_GRANT, Scope::default(), "ada@example.com").unwrap();
        assert_eq!(renew(&path, &standing.pass), None, "just made: nothing to move");
        // Ten days on.
        let age = |by: u64| {
            update(&path, |s| s.passes.iter_mut().for_each(|p| p.expires -= by)).unwrap();
        };
        age(10 * day);
        let renewed = renew(&path, &standing.pass).expect("a visit starts its time over");
        assert!(renewed >= now() + MAX_GRANT.as_secs() - 5);
        assert_eq!(pass_expiry(&path, &standing.pass), Some(renewed));
        assert_eq!(renew(&path, &standing.pass), None, "once a day at most");
        assert_eq!(renew(&path, &plain.pass), None, "a directory's pass ends when it was going to");
        assert_eq!(renew(&path, "not-a-pass"), None);
        // Unused past its time: gone, and a visit doesn't bring it back.
        age(31 * day);
        assert_eq!(renew(&path, &standing.pass), None);
        assert!(pass_expiry(&path, &standing.pass).is_none());
    }

    #[test]
    fn a_link_works_once_and_becomes_a_pass() {
        let path = temp();
        let link = create_link(&path, Duration::from_secs(86400), Scope::default()).unwrap();
        let granted = redeem_link(&path, &link.code, "Safari on iPad", ip())
            .unwrap()
            .expect("valid link");
        assert!(
            redeem_link(&path, &link.code, "x", ip()).unwrap().is_none(),
            "single use"
        );
        assert_eq!(pass_expiry(&path, &granted.pass), Some(granted.expires));
        assert!(pass_expiry(&path, "not-a-pass").is_none());
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains(&granted.pass),
            "only fingerprints are stored"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(revoke_all(&path).unwrap(), 1);
        assert!(pass_expiry(&path, &granted.pass).is_none());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_dead_owners_support_link_and_passes_are_reaped() {
        let path = temp().with_file_name("reap.json");
        let ttl = Duration::from_secs(3600);
        let support = Scope { ask: true, support: true, ..Scope::default() };
        let dead = create_owned_link(&path, ttl, ttl, support.clone(), Some(111)).unwrap();
        let live = create_owned_link(&path, ttl, ttl, support, Some(222)).unwrap();
        let plain = create_link(&path, ttl, Scope::default()).unwrap();
        let d = redeem_link(&path, &dead.code, "Chrome on Linux", ip()).unwrap().unwrap();
        let l = redeem_link(&path, &live.code, "Chrome on Linux", ip()).unwrap().unwrap();
        let p = redeem_link(&path, &plain.code, "Safari on iPhone", ip()).unwrap().unwrap();
        assert!(link_scope(&path, &live.code).unwrap().support);
        assert_eq!(reap_orphaned_support(&path, |pid| pid == 222).unwrap(), 1);
        assert!(pass_expiry(&path, &d.pass).is_none(), "the dead owner's helper is out");
        assert!(pass_expiry(&path, &l.pass).is_some());
        assert!(pass_expiry(&path, &p.pass).is_some());
        assert_eq!(reap_orphaned_support(&path, |pid| pid == 222).unwrap(), 0);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn revoking_a_link_takes_only_its_own_passes() {
        let path = temp().with_file_name("by-link.json");
        let helper = create_link_for(&path, Duration::from_secs(3600), Duration::from_secs(3600), Scope { ask: true, ..Scope::default() }).unwrap();
        let mine = create_link(&path, Duration::from_secs(3600), Scope::default()).unwrap();
        let h = redeem_link(&path, &helper.code, "Chrome on Linux", ip()).unwrap().unwrap();
        // The same device again (another browser): a second pass from the same link.
        let h2 = redeem_link(&path, &helper.code, "Firefox on Linux", ip()).unwrap().unwrap();
        let m = redeem_link(&path, &mine.code, "Safari on iPhone", ip()).unwrap().unwrap();

        // Ending the helper's sessions keeps the link (they can come back on it)...
        assert_eq!(revoke_link(&path, &helper.code, false).unwrap(), 2);
        assert!(pass_expiry(&path, &h.pass).is_none());
        assert!(pass_expiry(&path, &h2.pass).is_none());
        assert!(pass_expiry(&path, &m.pass).is_some(), "other links' passes stay");
        // ...ending support removes it too.
        assert_eq!(revoke_link(&path, &helper.code, true).unwrap(), 0);
        assert!(redeem_link(&path, &helper.code, "Chrome on Linux", ip()).unwrap().is_none());
        assert!(pass_expiry(&path, &m.pass).is_some());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_dead_owners_passes_go_even_after_its_link_expired() {
        let path = temp().with_file_name("reap-expired.json");
        let hour = Duration::from_secs(3600);
        let support = Scope { ask: true, support: true, ..Scope::default() };
        let link = create_owned_link(&path, hour, 4 * hour, support, Some(111)).unwrap();
        let helper = redeem_link(&path, &link.code, "Chrome on Linux", ip()).unwrap().unwrap();
        // The link's hour is up, and something else writes the file.
        update(&path, |s| s.links[0].expires = 1).unwrap();
        create_link(&path, hour, Scope::default()).unwrap();
        assert!(has_owned_links(&path));
        assert!(redeem_link(&path, &link.code, "Chrome on Linux", ip()).unwrap().is_none(), "expired: it opens for nobody");
        assert!(pass_expiry(&path, &helper.pass).is_some());
        assert_eq!(reap_orphaned_support(&path, |_| false).unwrap(), 1);
        assert!(pass_expiry(&path, &helper.pass).is_none(), "the helper is out");
        assert!(!has_owned_links(&path));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_retired_link_opens_for_nobody_and_keeps_what_it_let_in() {
        let path = temp().with_file_name("retire.json");
        let hour = Duration::from_secs(3600);
        let a = create_owned_link(&path, hour, hour, Scope::default(), Some(111)).unwrap();
        let in_already = redeem_link(&path, &a.code, "Chrome on Linux", ip()).unwrap().unwrap();
        retire_link(&path, &a.code).unwrap();
        assert!(redeem_link(&path, &a.code, "Chrome on Linux", ip()).unwrap().is_none());
        assert!(pass_expiry(&path, &in_already.pass).is_some());
        assert_eq!(revoke_link(&path, &a.code, true).unwrap(), 1, "still tied to it");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_revoked_device_cant_come_back_on_its_link() {
        let path = temp().with_file_name("revoke-reopen.json");
        let link = create_link(&path, Duration::from_secs(3600), Scope::default()).unwrap();
        let first = redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().unwrap();
        assert!(revoke(&path, &pass_id(&first.pass)).unwrap());
        assert!(check_pass(&path, &first.pass).is_none());
        assert!(redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().is_none());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn someone_turned_away_loses_the_pass_and_the_link() {
        let path = temp().with_file_name("turned-away.json");
        let scope = Scope { ask: true, ..Scope::default() };
        let link = create_link(&path, Duration::from_secs(3600), scope).unwrap();
        let g = redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().unwrap();
        revoke_pass(&path, &g.pass).unwrap();
        assert!(check_pass(&path, &g.pass).is_none());
        assert!(redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().is_none());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_pass_waits_only_so_long_for_its_passkey() {
        let path = temp().with_file_name("bind-wait.json");
        let scope = Scope { passkey: true, ..Scope::default() };
        let link = create_link(&path, Duration::from_secs(3600), scope.clone()).unwrap();
        let g = redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().unwrap();
        assert!(check_pass(&path, &g.pass).is_some(), "it can still register");
        let key = Passkey { id: "abc".into(), public_key: "def".into(), counter: 0 };
        // Waited too long: neither the pass nor a passkey for it counts any more.
        update(&path, |s| s.passes[0].created = 1).unwrap();
        assert!(check_pass(&path, &g.pass).is_none());
        assert!(!bind_passkey(&path, &g.pass, key.clone()).unwrap());
        // Bound in time: it lasts as long as the pass does.
        let path = path.with_file_name("bind-in-time.json");
        let link = create_link(&path, Duration::from_secs(3600), scope).unwrap();
        let g = redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().unwrap();
        assert!(bind_passkey(&path, &g.pass, key).unwrap());
        update(&path, |s| s.passes[0].created = 1).unwrap();
        assert!(check_pass(&path, &g.pass).is_some());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_app_link_gives_a_pass_for_that_app_alone() {
        let path = temp().with_file_name("app.json");
        let scope = Scope { app: Some("com.example.NotInstalled".into()), ..Scope::default() };
        let link = create_link(&path, Duration::from_secs(3600), scope.clone()).unwrap();
        assert_eq!(link_scope(&path, &link.code).unwrap().app.as_deref(), Some("com.example.NotInstalled"));
        let g = redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().unwrap();
        assert_eq!(check_pass(&path, &g.pass).unwrap().scope, scope);
        assert_eq!(scope.describe(), "only com.example.NotInstalled");
        // Access files from before app links read as whole-computer passes.
        let old: Scope = serde_json::from_str(r#"{"view_only":false,"files":true}"#).unwrap();
        assert_eq!(old.app, None);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn scopes_follow_the_link_and_passes_revoke_one_at_a_time() {
        let path = temp().with_file_name("scoped.json");
        let scope = Scope {
            view_only: true,
            files: false,
            ..Scope::default()
        };
        let a = create_link(&path, Duration::from_secs(3600), scope.clone()).unwrap();
        let b = create_link(&path, Duration::from_secs(3600), Scope::default()).unwrap();
        let ga = redeem_link(&path, &a.code, "Chrome on Windows", ip()).unwrap().unwrap();
        let gb = redeem_link(&path, &b.code, "Safari on iPad", ip()).unwrap().unwrap();
        assert_eq!(ga.scope, scope);
        assert_eq!(check_pass(&path, &ga.pass).unwrap().scope, scope);
        let listed = list(&path);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].device, "Chrome on Windows");
        assert_eq!(scope.describe(), "view only, no files");
        assert_eq!(Scope::default().describe(), "full control");
        assert!(!revoke(&path, "zz").unwrap(), "too short to be safe");
        assert!(revoke(&path, &listed[0].id).unwrap());
        assert!(check_pass(&path, &ga.pass).is_none());
        assert!(check_pass(&path, &gb.pass).is_some());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn deprovisioning_an_account_revokes_its_passes() {
        let path = temp().with_file_name("accounts.json");
        let a = grant_pass(&path, Duration::from_secs(3600), Scope::default(), "Ana@Example.com").unwrap();
        let b = grant_pass(&path, Duration::from_secs(3600), Scope::default(), "bob@example.com").unwrap();
        assert_eq!(revoke_account(&path, "ana@example.com").unwrap(), 1);
        assert!(check_pass(&path, &a.pass).is_none());
        assert!(check_pass(&path, &b.pass).is_some());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn old_access_files_mean_full_access() {
        let s: Scope = serde_json::from_str("{}").unwrap();
        assert_eq!(s, Scope::default());
    }

    #[test]
    fn passkeys_bind_once_and_counters_only_go_up() {
        let path = temp().with_file_name("passkey.json");
        let link = create_link(&path, Duration::from_secs(3600), Scope::default()).unwrap();
        let g = redeem_link(&path, &link.code, "x", ip()).unwrap().unwrap();
        let key = Passkey {
            id: "abc".into(),
            public_key: "def".into(),
            counter: 0,
        };
        assert!(bind_passkey(&path, &g.pass, key.clone()).unwrap());
        assert!(!bind_passkey(&path, &g.pass, key.clone()).unwrap(), "only once");
        assert_eq!(check_pass(&path, &g.pass).unwrap().passkey, Some(key));
        assert!(advance_passkey_counter(&path, &g.pass, 5).unwrap());
        assert!(!advance_passkey_counter(&path, &g.pass, 5).unwrap(), "replayed");
        assert!(!advance_passkey_counter(&path, &g.pass, 0).unwrap(), "went back");
        assert!(advance_passkey_counter(&path, &g.pass, 6).unwrap());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("30m").unwrap(), Duration::from_secs(1800));
        assert_eq!(
            parse_duration("7d").unwrap(),
            Duration::from_secs(7 * 86400)
        );
        assert!(parse_duration("soon").is_err());
        assert_eq!(describe(Duration::from_secs(86400)), "1 day");
        assert_eq!(describe(Duration::from_secs(7200)), "2 hours");
        assert_eq!(describe(Duration::from_secs(900)), "15 minutes");
        assert_eq!(describe(Duration::from_secs(86399)), "24 hours");
    }

    fn ip() -> std::net::IpAddr {
        "203.0.113.7".parse().unwrap()
    }

    #[test]
    fn the_same_device_can_open_a_link_in_another_browser() {
        let path = temp();
        let link = create_link(&path, Duration::from_secs(3600), Scope::default()).unwrap();
        let first = redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().unwrap();
        // Another browser on the same phone and network, while the link is still good.
        let second = redeem_link(&path, &link.code, "Chrome on iPhone", ip()).unwrap().unwrap();
        assert_ne!(first.pass, second.pass);
        // It ends when the first pass does: reopening never extends access.
        assert_eq!(first.expires, second.expires);
        assert!(check_pass(&path, &first.pass).is_some() && check_pass(&path, &second.pass).is_some());
        assert_eq!(list(&path).len(), 2);
    }

    #[test]
    fn another_network_or_device_finds_the_link_used() {
        let path = temp();
        let link = create_link(&path, Duration::from_secs(3600), Scope::default()).unwrap();
        redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().unwrap();
        let elsewhere: std::net::IpAddr = "198.51.100.9".parse().unwrap();
        assert!(redeem_link(&path, &link.code, "Chrome on iPhone", elsewhere).unwrap().is_none());
        assert!(redeem_link(&path, &link.code, "Chrome on Windows", ip()).unwrap().is_none());
        assert_eq!(list(&path).len(), 1);
    }

    #[test]
    fn a_link_lets_in_a_few_browsers_at_most() {
        let path = temp();
        let link = create_link(&path, Duration::from_secs(3600), Scope::default()).unwrap();
        for _ in 0..LINK_DEVICES {
            assert!(redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().is_some());
        }
        assert!(redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().is_none());
    }

    #[test]
    fn a_passkey_link_belongs_to_one_device() {
        let path = temp();
        let scope = Scope { passkey: true, ..Default::default() };
        let link = create_link(&path, Duration::from_secs(3600), scope).unwrap();
        redeem_link(&path, &link.code, "Safari on iPhone", ip()).unwrap().unwrap();
        assert!(redeem_link(&path, &link.code, "Chrome on iPhone", ip()).unwrap().is_none());
    }

    #[test]
    fn an_ipv6_device_keeps_its_link_across_privacy_addresses() {
        let path = temp();
        let link = create_link(&path, Duration::from_secs(3600), Scope::default()).unwrap();
        let a: std::net::IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: std::net::IpAddr = "2001:db8:1:2:bbbb::2".parse().unwrap();
        let other: std::net::IpAddr = "2001:db8:1:3::1".parse().unwrap();
        redeem_link(&path, &link.code, "Safari on iPhone", a).unwrap().unwrap();
        assert!(redeem_link(&path, &link.code, "Chrome on iPhone", other).unwrap().is_none());
        assert!(redeem_link(&path, &link.code, "Chrome on iPhone", b).unwrap().is_some());
    }
}
