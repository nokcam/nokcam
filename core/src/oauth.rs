//! Подключение личных облаков по OAuth 2.0 + PKCE без официальных тяжёлых SDK (ТЗ, 5.6).
//! Вход выполняется на Android через Custom Tabs (AppAuth) и deep link, а обмен токенов,
//! их обновление и передача файлов идут напрямую через HTTPS API самих облаков.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthProvider {
    GoogleDrive,
    Dropbox,
    OneDrive,
    YandexDisk,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuth2Config {
    pub provider: OAuthProvider,
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_ms: i64,
    #[serde(default = "default_folder")]
    pub root_folder: String,
}

fn default_folder() -> String {
    "nokcam".to_string()
}

impl OAuthProvider {
    pub fn label(&self) -> &'static str {
        match self {
            Self::GoogleDrive => "Google Диск",
            Self::Dropbox => "Dropbox",
            Self::OneDrive => "OneDrive",
            Self::YandexDisk => "Яндекс Диск",
        }
    }

    fn authorize_endpoint(&self) -> &'static str {
        match self {
            Self::GoogleDrive => "https://accounts.google.com/o/oauth2/v2/auth",
            Self::Dropbox => "https://www.dropbox.com/oauth2/authorize",
            Self::OneDrive => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            Self::YandexDisk => "https://oauth.yandex.com/authorize",
        }
    }

    fn token_endpoint(&self) -> &'static str {
        match self {
            Self::GoogleDrive => "https://oauth2.googleapis.com/token",
            Self::Dropbox => "https://api.dropboxapi.com/oauth2/token",
            Self::OneDrive => "https://login.microsoftonline.com/common/oauth2/v2.0/token",
            Self::YandexDisk => "https://oauth.yandex.com/token",
        }
    }

    fn scope(&self) -> &'static str {
        match self {
            Self::GoogleDrive => "https://www.googleapis.com/auth/drive.file",
            Self::Dropbox => "files.content.write files.content.read",
            Self::OneDrive => "offline_access Files.ReadWrite",
            Self::YandexDisk => "cloud_api:disk.app_folder",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
}

pub fn generate_pkce() -> PkcePair {
    let seed = iroh::SecretKey::generate().to_bytes();
    let verifier = B64URL.encode(seed);
    let challenge = B64URL.encode(Sha256::digest(verifier.as_bytes()));
    let state_seed = iroh::SecretKey::generate().to_bytes();
    let state = B64URL.encode(&state_seed[..16]);
    PkcePair {
        verifier,
        challenge,
        state,
    }
}

fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn authorize_url(
    provider: OAuthProvider,
    client_id: &str,
    redirect_uri: &str,
    pkce: &PkcePair,
) -> String {
    let mut url = format!(
        "{}?client_id={}&response_type=code&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
        provider.authorize_endpoint(),
        url_encode(client_id),
        url_encode(redirect_uri),
        url_encode(provider.scope()),
        url_encode(&pkce.state),
        url_encode(&pkce.challenge),
    );
    if provider == OAuthProvider::GoogleDrive {
        url.push_str("&access_type=offline&prompt=consent");
    } else if provider == OAuthProvider::Dropbox {
        // Без token_access_type=offline Dropbox выдаёт только краткоживущий access-токен.
        url.push_str("&token_access_type=offline");
    }
    url
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    pub expires_in: i64,
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn post_token_form(provider: OAuthProvider, form: &str) -> Result<TokenSet, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut resp = agent
        .post(provider.token_endpoint())
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form.as_bytes())
        .map_err(|e| format!("Ошибка авторизации {}: {e}", provider.label()))?;
    let status = resp.status();
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Ошибка чтения ответа авторизации: {e}"))?;
    if !status.is_success() {
        let snippet: String = text.chars().take(300).collect();
        return Err(format!(
            "Ошибка авторизации {}: http {status}: {snippet}",
            provider.label()
        ));
    }
    serde_json::from_str::<TokenSet>(&text)
        .map_err(|e| format!("Некорректный ответ сервера авторизации: {e}"))
}

pub fn exchange_code(
    provider: OAuthProvider,
    client_id: &str,
    client_secret: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<TokenSet, String> {
    let mut pairs = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", client_id),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
    ];
    if !client_secret.is_empty() {
        pairs.push(("client_secret", client_secret));
    }
    let tokens = post_token_form(provider, &form_encode(&pairs))?;
    if tokens.refresh_token.is_empty() {
        return Err(
            "Сервис не выдал refresh-токен. Для Google повторите вход с prompt=consent."
                .to_string(),
        );
    }
    Ok(tokens)
}

pub fn refresh(
    provider: OAuthProvider,
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
) -> Result<TokenSet, String> {
    let mut pairs = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", client_id),
    ];
    if !client_secret.is_empty() {
        pairs.push(("client_secret", client_secret));
    }
    let mut tokens = post_token_form(provider, &form_encode(&pairs))?;
    if tokens.refresh_token.is_empty() {
        tokens.refresh_token = refresh_token.to_string();
    }
    Ok(tokens)
}

fn bearer_header(token: &str) -> String {
    format!("Bearer {token}")
}

fn make_agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(timeout_secs)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn remote_path(cfg: &OAuth2Config, remote_name: &str) -> String {
    let folder = cfg.root_folder.trim_matches('/');
    if folder.is_empty() {
        remote_name.to_string()
    } else {
        format!("{folder}/{remote_name}")
    }
}

fn check_response(resp: ureq::http::Response<ureq::Body>, what: &str) -> Result<Vec<u8>, String> {
    let status = resp.status();
    let mut resp = resp;
    let bytes = resp
        .body_mut()
        .read_to_vec()
        .map_err(|e| format!("{what}: ошибка чтения ответа: {e}"))?;
    if !status.is_success() {
        let snippet: String = String::from_utf8_lossy(&bytes).chars().take(300).collect();
        return Err(format!("{what}: http {status}: {snippet}"));
    }
    Ok(bytes)
}

fn extract_href(bytes: &[u8], what: &str) -> Result<String, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("{what}: неверный UTF-8: {e}"))?;
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("href").and_then(|h| h.as_str()).map(str::to_string))
        .ok_or_else(|| format!("{what}: сервер не вернул ссылку"))
}

fn ensure_yandex_folder(agent: &ureq::Agent, auth: &str, folder: &str) -> Result<(), String> {
    let mut current = String::from("app:");
    for part in folder.split('/').filter(|p| !p.is_empty()) {
        current.push('/');
        current.push_str(part);
        let resp = agent
            .put(&format!(
                "https://cloud-api.yandex.net/v1/disk/resources?path={}",
                url_encode(&current)
            ))
            .header("Authorization", auth)
            .send_empty()
            .map_err(|e| format!("Яндекс Диск: не удалось создать папку {current}: {e}"))?;
        // 409 Conflict означает, что папка уже существует.
        if resp.status().as_u16() != 409 {
            check_response(resp, "Яндекс Диск: создание папки")?;
        }
    }
    Ok(())
}

fn google_file_id(agent: &ureq::Agent, auth: &str, name: &str) -> Result<String, String> {
    let query = format!(
        "name = '{}' and trashed = false",
        name.replace('\\', "\\\\").replace('\'', "\\'")
    );
    let resp = agent
        .get(&format!(
            "https://www.googleapis.com/drive/v3/files?q={}&spaces=drive&fields=files(id)",
            url_encode(&query)
        ))
        .header("Authorization", auth)
        .call()
        .map_err(|e| format!("Google Диск: поиск файла не удался: {e}"))?;
    let bytes = check_response(resp, "Google Диск: поиск файла")?;
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| {
            v.get("files")?
                .as_array()?
                .first()?
                .get("id")?
                .as_str()
                .map(str::to_string)
        })
        .ok_or_else(|| "Google Диск: файл не найден".to_string())
}

/// Загрузить файл через REST API облака.
pub fn upload_bytes(cfg: &OAuth2Config, remote_name: &str, data: &[u8]) -> Result<(), String> {
    let path = remote_path(cfg, remote_name);
    let agent = make_agent(60);
    let auth = bearer_header(&cfg.access_token);

    match cfg.provider {
        OAuthProvider::GoogleDrive => {
            // Resumable upload работает и для небольших снимков, и для роликов до 5 ТБ.
            let metadata = serde_json::json!({"name": remote_name}).to_string();
            let init = agent
                .post("https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable")
                .header("Authorization", &auth)
                .header("Content-Type", "application/json; charset=UTF-8")
                .header("X-Upload-Content-Type", "application/octet-stream")
                .header("X-Upload-Content-Length", &data.len().to_string())
                .send(metadata.as_bytes())
                .map_err(|e| format!("Google Диск: инициализация загрузки не удалась: {e}"))?;
            let location = init
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "Google Диск: сервер не вернул адрес сессии".to_string())?
                .to_string();
            check_response(init, "Google Диск: инициализация")?;
            let resp = agent
                .put(&location)
                .header("Content-Type", "application/octet-stream")
                .send(data)
                .map_err(|e| format!("Google Диск: ошибка передачи файла: {e}"))?;
            check_response(resp, "Google Диск: передача файла")?;
            Ok(())
        }
        OAuthProvider::Dropbox => {
            let arg = serde_json::json!({
                "path": format!("/{path}"),
                "mode": "overwrite",
                "mute": true,
            })
            .to_string();
            let resp = agent
                .post("https://content.dropboxapi.com/2/files/upload")
                .header("Authorization", &auth)
                .header("Dropbox-API-Arg", &arg)
                .header("Content-Type", "application/octet-stream")
                .send(data)
                .map_err(|e| format!("Dropbox: ошибка загрузки: {e}"))?;
            check_response(resp, "Dropbox: загрузка")?;
            Ok(())
        }
        OAuthProvider::OneDrive => {
            let encoded: Vec<String> = path.split('/').map(url_encode).collect();
            let url = format!(
                "https://graph.microsoft.com/v1.0/me/drive/root:/{}:/content",
                encoded.join("/")
            );
            let resp = agent
                .put(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/octet-stream")
                .send(data)
                .map_err(|e| format!("OneDrive: ошибка загрузки: {e}"))?;
            check_response(resp, "OneDrive: загрузка")?;
            Ok(())
        }
        OAuthProvider::YandexDisk => {
            // Доступ cloud_api:disk.app_folder ограничивает запись папкой приложения (app:/).
            ensure_yandex_folder(&agent, &auth, &cfg.root_folder)?;
            let disk_path = format!("app:/{path}");
            let encoded = url_encode(&disk_path);
            let resp = agent
                .get(&format!(
                    "https://cloud-api.yandex.net/v1/disk/resources/upload?path={encoded}&overwrite=true"
                ))
                .header("Authorization", &auth)
                .call()
                .map_err(|e| format!("Яндекс Диск: не удалось получить адрес загрузки: {e}"))?;
            let bytes = check_response(resp, "Яндекс Диск: получение адреса загрузки")?;
            let href = extract_href(&bytes, "Яндекс Диск")?;
            let resp = agent
                .put(&href)
                .header("Content-Type", "application/octet-stream")
                .send(data)
                .map_err(|e| format!("Яндекс Диск: ошибка передачи файла: {e}"))?;
            check_response(resp, "Яндекс Диск: передача файла")?;
            Ok(())
        }
    }
}

/// Скачать файл из облака (для проверки записи и восстановления).
pub fn download_bytes(cfg: &OAuth2Config, remote_name: &str) -> Result<Vec<u8>, String> {
    let path = remote_path(cfg, remote_name);
    let agent = make_agent(120);
    let auth = bearer_header(&cfg.access_token);

    match cfg.provider {
        OAuthProvider::GoogleDrive => {
            let id = google_file_id(&agent, &auth, remote_name)?;
            let resp = agent
                .get(&format!(
                    "https://www.googleapis.com/drive/v3/files/{id}?alt=media"
                ))
                .header("Authorization", &auth)
                .call()
                .map_err(|e| format!("Google Диск: скачивание не удалось: {e}"))?;
            check_response(resp, "Google Диск: скачивание")
        }
        OAuthProvider::Dropbox => {
            let arg = serde_json::json!({"path": format!("/{path}")}).to_string();
            let resp = agent
                .post("https://content.dropboxapi.com/2/files/download")
                .header("Authorization", &auth)
                .header("Dropbox-API-Arg", &arg)
                .send_empty()
                .map_err(|e| format!("Dropbox: скачивание не удалось: {e}"))?;
            check_response(resp, "Dropbox: скачивание")
        }
        OAuthProvider::OneDrive => {
            let encoded: Vec<String> = path.split('/').map(url_encode).collect();
            let url = format!(
                "https://graph.microsoft.com/v1.0/me/drive/root:/{}:/content",
                encoded.join("/")
            );
            let resp = agent
                .get(&url)
                .header("Authorization", &auth)
                .call()
                .map_err(|e| format!("OneDrive: скачивание не удалось: {e}"))?;
            check_response(resp, "OneDrive: скачивание")
        }
        OAuthProvider::YandexDisk => {
            let disk_path = format!("app:/{path}");
            let resp = agent
                .get(&format!(
                    "https://cloud-api.yandex.net/v1/disk/resources/download?path={}",
                    url_encode(&disk_path)
                ))
                .header("Authorization", &auth)
                .call()
                .map_err(|e| format!("Яндекс Диск: не удалось получить адрес скачивания: {e}"))?;
            let bytes = check_response(resp, "Яндекс Диск: получение адреса скачивания")?;
            let href = extract_href(&bytes, "Яндекс Диск")?;
            let resp = agent
                .get(&href)
                .call()
                .map_err(|e| format!("Яндекс Диск: скачивание не удалось: {e}"))?;
            check_response(resp, "Яндекс Диск: скачивание")
        }
    }
}

/// Удалить файл из облака (срок хранения копий и служебная проба).
pub fn delete_file(cfg: &OAuth2Config, remote_name: &str) -> Result<(), String> {
    let path = remote_path(cfg, remote_name);
    let agent = make_agent(30);
    let auth = bearer_header(&cfg.access_token);

    match cfg.provider {
        OAuthProvider::GoogleDrive => {
            let id = google_file_id(&agent, &auth, remote_name)?;
            let resp = agent
                .delete(&format!("https://www.googleapis.com/drive/v3/files/{id}"))
                .header("Authorization", &auth)
                .call()
                .map_err(|e| format!("Google Диск: удаление не удалось: {e}"))?;
            check_response(resp, "Google Диск: удаление")?;
            Ok(())
        }
        OAuthProvider::Dropbox => {
            let resp = agent
                .post("https://api.dropboxapi.com/2/files/delete_v2")
                .header("Authorization", &auth)
                .header("Content-Type", "application/json")
                .send(
                    serde_json::json!({"path": format!("/{path}")})
                        .to_string()
                        .as_bytes(),
                )
                .map_err(|e| format!("Dropbox: удаление не удалось: {e}"))?;
            check_response(resp, "Dropbox: удаление")?;
            Ok(())
        }
        OAuthProvider::OneDrive => {
            let encoded: Vec<String> = path.split('/').map(url_encode).collect();
            let url = format!(
                "https://graph.microsoft.com/v1.0/me/drive/root:/{}",
                encoded.join("/")
            );
            let resp = agent
                .delete(&url)
                .header("Authorization", &auth)
                .call()
                .map_err(|e| format!("OneDrive: удаление не удалось: {e}"))?;
            check_response(resp, "OneDrive: удаление")?;
            Ok(())
        }
        OAuthProvider::YandexDisk => {
            let disk_path = format!("app:/{path}");
            let resp = agent
                .delete(&format!(
                    "https://cloud-api.yandex.net/v1/disk/resources?path={}&permanently=true",
                    url_encode(&disk_path)
                ))
                .header("Authorization", &auth)
                .call()
                .map_err(|e| format!("Яндекс Диск: удаление не удалось: {e}"))?;
            check_response(resp, "Яндекс Диск: удаление")?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc7636_vector_and_urls_are_valid() {
        // Классический тестовый вектор RFC 7636 Appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        let challenge = B64URL.encode(Sha256::digest(verifier.as_bytes()));
        assert_eq!(challenge, expected);

        let pkce = generate_pkce();
        assert_eq!(pkce.verifier.len(), 43);
        for provider in [
            OAuthProvider::GoogleDrive,
            OAuthProvider::Dropbox,
            OAuthProvider::OneDrive,
            OAuthProvider::YandexDisk,
        ] {
            let url = authorize_url(provider, "client-123", "nokcam://oauth/callback", &pkce);
            assert!(url.contains("code_challenge_method=S256"));
            assert!(url.contains("client_id=client-123"));
            assert!(url.contains("nokcam%3A%2F%2Foauth%2Fcallback"));
        }
        let dbx = authorize_url(
            OAuthProvider::Dropbox,
            "client-123",
            "nokcam://oauth/callback",
            &pkce,
        );
        assert!(dbx.contains("token_access_type=offline"));
    }

    #[test]
    fn form_encoding_escapes_special_characters() {
        let encoded = form_encode(&[("code", "a+b/c=d"), ("scope", "a b")]);
        assert_eq!(encoded, "code=a%2Bb%2Fc%3Dd&scope=a%20b");
    }
}
