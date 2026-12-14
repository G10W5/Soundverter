use crate::config::AuthMode;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use directories::BaseDirs;
use directories::UserDirs;
use rusqlite::{Connection, OpenFlags};
use sha1::{Digest, Sha1};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirefoxProfile {
    pub display_name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SoundCloudAuth {
    pub oauth_token: Option<String>,
    pub cookie_header: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct YouTubeAuth {
    pub cookie_header: Option<String>,
    pub sapisid: Option<String>,
}

impl YouTubeAuth {
    pub fn has_cookies(&self) -> bool {
        self.cookie_header.as_deref().is_some_and(|c| !c.is_empty())
    }

    pub fn sapisidhash(&self, origin: &str) -> Option<String> {
        let sapisid = self.sapisid.as_deref()?.trim();
        if sapisid.is_empty() {
            return None;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut hasher = Sha1::new();
        hasher.update(format!("{ts} {sapisid} {origin}").as_bytes());
        let digest = hasher.finalize();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        Some(format!("SAPISIDHASH {ts}_{hex}"))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthBundle {
    pub soundcloud: SoundCloudAuth,
    pub youtube: YouTubeAuth,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn detect_firefox_profiles() -> Vec<FirefoxProfile> {
    let mut candidate_roots = Vec::new();

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    if let Some(base) = BaseDirs::new() {
        #[cfg(target_os = "windows")]
        {
            candidate_roots.push(base.config_dir().join("Mozilla").join("Firefox").join("Profiles"));
            candidate_roots.push(base.data_dir().join("Mozilla").join("Firefox").join("Profiles"));
        }
        #[cfg(target_os = "macos")]
        {
            candidate_roots.push(base.data_dir().join("Firefox").join("Profiles"));
        }
    }

    if let Some(_user) = UserDirs::new() {
        #[cfg(target_os = "windows")]
        {
            if let Ok(appdata) = std::env::var("APPDATA") {
                candidate_roots.push(
                    PathBuf::from(appdata)
                        .join("Mozilla")
                        .join("Firefox")
                        .join("Profiles"),
                );
            }
        }
        #[cfg(target_os = "linux")]
        {
            let home = _user.home_dir();
            candidate_roots.push(home.join(".mozilla").join("firefox"));
            candidate_roots.push(home.join("snap/firefox/common/.mozilla/firefox"));
            candidate_roots.push(home.join(".var/app/org.mozilla.firefox/.mozilla/firefox"));
        }
        #[cfg(target_os = "macos")]
        {
            let home = _user.home_dir();
            candidate_roots.push(home.join("Library/Application Support/Firefox/Profiles"));
        }
    }

    let mut profiles = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();

    for root in candidate_roots {
        if !root.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            if !p.join("cookies.sqlite").is_file() {
                continue;
            }
            let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if !seen_paths.insert(canon) {
                continue;
            }
            let raw_name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("profile")
                .to_string();
            let display_name = match raw_name.split_once('.') {
                Some((_, suffix)) if !suffix.is_empty() => suffix.to_string(),
                _ => raw_name,
            };
            profiles.push(FirefoxProfile {
                display_name,
                path: p,
            });
        }
    }

    profiles.sort_by(|a, b| {
        let a_def = a.display_name.contains("default");
        let b_def = b.display_name.contains("default");
        b_def
            .cmp(&a_def)
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    profiles
}

pub fn load_auth(mode: &AuthMode) -> Result<SoundCloudAuth, String> {
    Ok(load_auth_bundle(mode)?.soundcloud)
}

pub fn load_auth_bundle(mode: &AuthMode) -> Result<AuthBundle, String> {
    match mode {
        AuthMode::None => Ok(AuthBundle::default()),
        AuthMode::FirefoxProfile { path, .. } => load_bundle_from_firefox(path),
        AuthMode::CookiesFile(path) => load_bundle_from_cookies_txt(path),
        AuthMode::OAuthToken(token) => {
            let trimmed = token.trim().trim_matches('"').to_string();
            let sc = if trimmed.is_empty() {
                SoundCloudAuth::default()
            } else {
                SoundCloudAuth {
                    oauth_token: Some(trimmed),
                    cookie_header: None,
                }
            };
            Ok(AuthBundle {
                soundcloud: sc,
                youtube: YouTubeAuth::default(),
            })
        }
    }
}

pub fn load_from_firefox(profile_dir: &Path) -> Result<SoundCloudAuth, String> {
    let bundle = load_bundle_from_firefox(profile_dir)?;
    if bundle.soundcloud.cookie_header.is_none() && bundle.soundcloud.oauth_token.is_none() {
        return Err(
            "No soundcloud.com cookies found in that Firefox profile. Sign into soundcloud.com in Firefox first."
                .to_string(),
        );
    }
    Ok(bundle.soundcloud)
}

pub fn load_bundle_from_firefox(profile_dir: &Path) -> Result<AuthBundle, String> {
    let src_db = profile_dir.join("cookies.sqlite");
    if !src_db.is_file() {
        return Err(format!(
            "Firefox cookies database not found at {}",
            src_db.display()
        ));
    }

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!(
        "soundverter_ff_{}_{}",
        std::process::id(),
        nonce
    ));
    fs::create_dir_all(&tmp_dir)
        .map_err(|e| format!("Failed to create temp directory for Firefox cookies: {e}"))?;
    let _guard = TempDirGuard(tmp_dir.clone());

    let dst_db = tmp_dir.join("cookies.sqlite");
    fs::copy(&src_db, &dst_db)
        .map_err(|e| format!("Failed to copy Firefox cookies.sqlite: {e}"))?;

    for suffix in ["-wal", "-shm"] {
        let sidecar = profile_dir.join(format!("cookies.sqlite{suffix}"));
        if sidecar.is_file() {
            let _ = fs::copy(&sidecar, tmp_dir.join(format!("cookies.sqlite{suffix}")));
        }
    }

    let conn = Connection::open_with_flags(&dst_db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("Failed to open copied Firefox cookies DB: {e}"))?;

    let mut stmt = conn
        .prepare(
            "SELECT host, name, value FROM moz_cookies WHERE host LIKE '%soundcloud.com' OR host LIKE '%youtube.com'",
        )
        .map_err(|e| format!("Failed to query moz_cookies: {e}"))?;

    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| format!("Failed to read Firefox cookies: {e}"))?;

    let mut acc = CookieAccumulator::default();
    for row in rows {
        let (host, name, value) = row.map_err(|e| format!("Cookie row read error: {e}"))?;
        acc.push(&host, &name, &value);
    }

    acc.finish(
        "No soundcloud.com or youtube.com cookies found in that Firefox profile. Sign into SoundCloud or YouTube in Firefox first.",
    )
}

pub fn load_from_cookies_txt(path: &Path) -> Result<SoundCloudAuth, String> {
    let bundle = load_bundle_from_cookies_txt(path)?;
    if bundle.soundcloud.cookie_header.is_none() && bundle.soundcloud.oauth_token.is_none() {
        return Err(format!(
            "No soundcloud.com cookies found in {}.",
            path.display()
        ));
    }
    Ok(bundle.soundcloud)
}

pub fn load_bundle_from_cookies_txt(path: &Path) -> Result<AuthBundle, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read cookies file {}: {e}", path.display()))?;

    let mut acc = CookieAccumulator::default();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let effective = if let Some(rest) = trimmed.strip_prefix("#HttpOnly_") {
            rest
        } else if trimmed.starts_with('#') {
            continue;
        } else {
            trimmed
        };

        let fields: Vec<&str> = effective.split('\t').collect();
        if fields.len() < 7 {
            continue;
        }
        acc.push(fields[0].trim(), fields[5].trim(), fields[6].trim());
    }

    acc.finish(&format!(
        "No soundcloud.com or youtube.com cookies found in {}.",
        path.display()
    ))
}

#[derive(Default)]
struct CookieAccumulator {
    sc_pairs: Vec<String>,
    sc_oauth: Option<String>,
    yt_pairs: Vec<String>,
    yt_sapisid: Option<String>,
    yt_3p_sapisid: Option<String>,
}

impl CookieAccumulator {
    fn push(&mut self, host: &str, name: &str, value: &str) {
        if name.is_empty() {
            return;
        }
        let bare = host.trim().to_ascii_lowercase();
        let bare = bare.trim_start_matches('.');
        if bare == "soundcloud.com" || bare.ends_with(".soundcloud.com") {
            if name == "oauth_token" {
                let cleaned = value.trim().trim_matches('"').to_string();
                if !cleaned.is_empty() {
                    self.sc_oauth = Some(cleaned);
                }
            }
            self.sc_pairs.push(format!("{name}={value}"));
        } else if bare == "youtube.com" || bare.ends_with(".youtube.com") {
            if name == "SAPISID" {
                let cleaned = value.trim().trim_matches('"').to_string();
                if !cleaned.is_empty() {
                    self.yt_sapisid = Some(cleaned);
                }
            } else if name == "__Secure-3PAPISID" {
                let cleaned = value.trim().trim_matches('"').to_string();
                if !cleaned.is_empty() {
                    self.yt_3p_sapisid = Some(cleaned);
                }
            }
            self.yt_pairs.push(format!("{name}={value}"));
        }
    }

    fn finish(self, empty_err: &str) -> Result<AuthBundle, String> {
        if self.sc_pairs.is_empty() && self.yt_pairs.is_empty() {
            return Err(empty_err.to_string());
        }
        Ok(AuthBundle {
            soundcloud: SoundCloudAuth {
                oauth_token: self.sc_oauth,
                cookie_header: (!self.sc_pairs.is_empty()).then(|| self.sc_pairs.join("; ")),
            },
            youtube: YouTubeAuth {
                cookie_header: (!self.yt_pairs.is_empty()).then(|| self.yt_pairs.join("; ")),
                sapisid: self.yt_sapisid.or(self.yt_3p_sapisid),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_netscape_cookies_txt_with_sc_and_yt_and_sapisidhash() {
        let dir = std::env::temp_dir().join(format!("sv_test_cookies_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("cookies.txt");
        let content = "\
# Netscape HTTP Cookie File
.example.com\tTRUE\t/\tFALSE\t0\tignored\t123
.soundcloud.com\tTRUE\t/\tTRUE\t1900000000\tsc_anonymous_id\t\"anon-1\"
#HttpOnly_.soundcloud.com\tTRUE\t/\tTRUE\t1900000000\toauth_token\t2-299999-123456-abcDEF
.youtube.com\tTRUE\t/\tTRUE\t1900000000\tSAPISID\tsapisid-val-123
#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1900000000\tSID\tyt-sid-abc
";
        fs::write(&file, content).unwrap();

        let bundle = load_bundle_from_cookies_txt(&file).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(
            bundle.soundcloud.oauth_token.as_deref(),
            Some("2-299999-123456-abcDEF")
        );
        let sc_hdr = bundle.soundcloud.cookie_header.unwrap();
        assert!(sc_hdr.contains("sc_anonymous_id=\"anon-1\""));
        assert!(sc_hdr.contains("oauth_token=2-299999-123456-abcDEF"));
        assert!(!sc_hdr.contains("yt-sid-abc"));

        assert_eq!(bundle.youtube.sapisid.as_deref(), Some("sapisid-val-123"));
        let yt_hdr = bundle.youtube.cookie_header.as_deref().unwrap();
        assert!(yt_hdr.contains("SAPISID=sapisid-val-123"));
        assert!(yt_hdr.contains("SID=yt-sid-abc"));
        assert!(!yt_hdr.contains("ignored"));

        let hash_hdr = bundle.youtube.sapisidhash("https://www.youtube.com").unwrap();
        assert!(hash_hdr.starts_with("SAPISIDHASH "));
        let (_ts, hex) = hash_hdr
            .strip_prefix("SAPISIDHASH ")
            .unwrap()
            .split_once('_')
            .unwrap();
        assert_eq!(hex.len(), 40);
    }

    #[test]
    fn loads_firefox_cookies_sqlite_copy_safely_for_sc_and_yt() {
        let dir = std::env::temp_dir().join(format!("sv_test_ff_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let db_path = dir.join("cookies.sqlite");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE moz_cookies (id INTEGER PRIMARY KEY, name TEXT, value TEXT, host TEXT)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO moz_cookies (name, value, host) VALUES (?1, ?2, ?3)",
            ("oauth_token", "2-test-token-999", ".soundcloud.com"),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO moz_cookies (name, value, host) VALUES (?1, ?2, ?3)",
            ("sc_session", "xyz", "soundcloud.com"),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO moz_cookies (name, value, host) VALUES (?1, ?2, ?3)",
            ("__Secure-3PAPISID", "yt-3p-sap", ".youtube.com"),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO moz_cookies (name, value, host) VALUES (?1, ?2, ?3)",
            ("other", "nope", ".github.com"),
        )
        .unwrap();
        drop(conn);

        let bundle = load_bundle_from_firefox(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(
            bundle.soundcloud.oauth_token.as_deref(),
            Some("2-test-token-999")
        );
        let sc_hdr = bundle.soundcloud.cookie_header.unwrap();
        assert!(sc_hdr.contains("oauth_token=2-test-token-999"));
        assert!(sc_hdr.contains("sc_session=xyz"));
        assert!(!sc_hdr.contains("other=nope"));

        assert_eq!(bundle.youtube.sapisid.as_deref(), Some("yt-3p-sap"));
        assert!(bundle
            .youtube
            .cookie_header
            .unwrap()
            .contains("__Secure-3PAPISID=yt-3p-sap"));
    }
}
