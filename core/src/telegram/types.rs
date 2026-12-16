use serde::{Deserialize, Serialize};

/// Роли участников системы (ТЗ, п. 5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// Полный доступ: охрана, сирена, «Всё в порядке», «Подтвердить тревогу».
    Full,
    /// Просмотр: снимки, статус, «Вживую», ролики — без охраны и сирены.
    Viewer,
    /// Только уведомления о тревогах, без кнопок.
    NotifyOnly,
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Full => "полный доступ",
            Self::Viewer => "просмотр",
            Self::NotifyOnly => "только уведомления",
        };
        f.write_str(text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub chat_id: i64,
    pub user_id: i64,
    pub display_name: String,
    pub role: Role,
    /// «Доступ на время» — миллисекунды Unix; None — бессрочно.
    pub expires_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub code: String,
    pub role: Role,
    pub expires_at_ms: i64,
    pub used: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventStatus {
    Active,
    FalseAlarm,
    Confirmed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertEvent {
    pub id: String,
    pub place: String,
    pub started_at_ms: i64,
    pub status: EventStatus,
    /// Идентификаторы отправленных сообщений `(chat_id, message_id)` для правки кнопок.
    pub message_ids: Vec<(i64, i64)>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Update {
    #[allow(dead_code)]
    pub update_id: i64,
    #[serde(default)]
    pub message: Option<IncomingMessage>,
    #[serde(default)]
    pub callback_query: Option<CallbackQuery>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IncomingMessage {
    pub chat: Chat,
    #[serde(default)]
    pub from: User,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub voice: Option<Voice>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Voice {
    pub file_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Chat {
    pub id: i64,
    #[serde(rename = "type", default)]
    pub kind: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct User {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub first_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CallbackMessage {
    pub message_id: i64,
    pub chat: Chat,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CallbackQuery {
    pub id: String,
    pub from: User,
    #[serde(default)]
    pub data: String,
    #[serde(default)]
    pub message: Option<CallbackMessage>,
}
