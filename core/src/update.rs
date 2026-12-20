//! App update checks via GitHub Releases (spec, section 5.13).
//! Compares versions and prepares the download and install command for the APK (installed by the user).

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub apk_url: String,
    pub notes: String,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    UpToDate,
    Available(ReleaseInfo),
}

pub fn parse_latest_release(json: &str, current_version: &str) -> Result<UpdateCheck, String> {
    let release: GithubRelease =
        serde_json::from_str(json).map_err(|e| format!("некорректный ответ GitHub: {e}"))?;
    let version = release.tag_name.trim_start_matches('v').to_string();
    if !version_is_newer(&version, current_version) {
        return Ok(UpdateCheck::UpToDate);
    }
    let apk = release
        .assets
        .into_iter()
        .find(|a| a.name.ends_with(".apk"))
        .ok_or_else(|| "в выпуске нет APK-файла".to_string())?;
    Ok(UpdateCheck::Available(ReleaseInfo {
        version,
        apk_url: apk.browser_download_url,
        notes: release.body,
    }))
}

pub fn version_is_newer(candidate: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim_start_matches('v')
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    let a = parse(candidate);
    let b = parse(current);
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_newer_release_apk() {
        let json = r#"{"tag_name":"v0.2.0","body":"Новое","assets":[{"name":"nokcam.apk","browser_download_url":"https://github.com/nokcam/nokcam/releases/download/v0.2.0/nokcam.apk"}]}"#;
        match parse_latest_release(json, "0.1.0").unwrap() {
            UpdateCheck::Available(info) => {
                assert_eq!(info.version, "0.2.0");
                assert!(info.apk_url.ends_with(".apk"));
            }
            UpdateCheck::UpToDate => panic!("ожидалось обновление"),
        }
        assert_eq!(
            parse_latest_release(json, "0.2.0").unwrap(),
            UpdateCheck::UpToDate
        );
    }
}
