//! The one place a title becomes upload identity fields. Steam titles keep
//! schema 1 (`steam_app_id`) so services that predate other stores accept
//! them; other stores send schema 2 (`store`, `store_app_id`). Only titles
//! whose adapter allows sharing ever get identity fields.
use portwyn_core::title_key::{Store, TitleKey};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const STEAM_SCHEMA: u32 = 1;
pub const STORE_SCHEMA: u32 = 2;

/// A field a schema version either carries (possibly null) or leaves out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Carried<T> {
    #[default]
    Omitted,
    Sent(Option<T>),
}

impl<T> Carried<T> {
    #[must_use]
    pub fn is_omitted(&self) -> bool {
        matches!(self, Self::Omitted)
    }
    fn sent(&self) -> Option<&Option<T>> {
        match self {
            Self::Omitted => None,
            Self::Sent(value) => Some(value),
        }
    }
}

impl<T: Serialize> Serialize for Carried<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Omitted => serializer.serialize_none(),
            Self::Sent(value) => value.serialize(serializer),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Carried<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(Self::Sent)
    }
}

/// Identity fields of an upload, flattened into the event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadIdentity {
    #[serde(default, skip_serializing_if = "Carried::is_omitted")]
    steam_app_id: Carried<u32>,
    #[serde(default, skip_serializing_if = "Carried::is_omitted")]
    store: Carried<Store>,
    #[serde(default, skip_serializing_if = "Carried::is_omitted")]
    store_app_id: Carried<String>,
}

impl Default for UploadIdentity {
    /// No title: schema 1 with a null Steam App ID.
    fn default() -> Self {
        Self {
            steam_app_id: Carried::Sent(None),
            store: Carried::Omitted,
            store_app_id: Carried::Omitted,
        }
    }
}

impl UploadIdentity {
    /// Fields for a title that may leave the Mac; `None` otherwise.
    #[must_use]
    pub fn shared(title: &TitleKey) -> Option<Self> {
        if !title.shareable() {
            return None;
        }
        Some(match title.steam_app_id() {
            Some(id) => Self {
                steam_app_id: Carried::Sent(Some(id)),
                ..Self::default()
            },
            None => Self {
                steam_app_id: Carried::Omitted,
                store: Carried::Sent(Some(title.store())),
                store_app_id: Carried::Sent(Some(title.store_app_id().to_owned())),
            },
        })
    }

    /// For events that may have no title: an unshareable or missing title
    /// sends none.
    #[must_use]
    pub fn optional(title: Option<&TitleKey>) -> Self {
        title.and_then(Self::shared).unwrap_or_default()
    }

    #[must_use]
    pub fn schema_version(&self) -> u32 {
        if self.store.is_omitted() {
            STEAM_SCHEMA
        } else {
            STORE_SCHEMA
        }
    }

    /// The title these fields name.
    #[must_use]
    pub fn title(&self) -> Option<TitleKey> {
        if let Some(Some(id)) = self.steam_app_id.sent() {
            return TitleKey::steam(*id);
        }
        match (self.store.sent(), self.store_app_id.sent()) {
            (Some(Some(store)), Some(Some(id))) => TitleKey::new(*store, id),
            _ => None,
        }
    }

    /// Fields match `schema_version` and name nothing unshareable.
    #[must_use]
    pub fn valid(&self, schema_version: u32) -> bool {
        let fits = match schema_version {
            STEAM_SCHEMA => {
                self.store.is_omitted()
                    && self.store_app_id.is_omitted()
                    && self.steam_app_id.sent().is_some()
            }
            STORE_SCHEMA => {
                self.steam_app_id.is_omitted()
                    && matches!(
                        (self.store.sent(), self.store_app_id.sent()),
                        (Some(None), Some(None)) | (Some(Some(_)), Some(Some(_)))
                    )
                    && !matches!(self.store.sent(), Some(Some(Store::Steam)))
            }
            _ => false,
        };
        let named = matches!(self.steam_app_id.sent(), Some(Some(_)))
            || matches!(self.store.sent(), Some(Some(_)));
        fits && (!named || self.title().is_some_and(|title| title.shareable()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn wire(title: Option<&TitleKey>) -> serde_json::Value {
        serde_json::to_value(UploadIdentity::optional(title)).unwrap()
    }

    #[test]
    fn steam_keeps_schema_one_and_other_stores_send_schema_two() {
        let steam = TitleKey::steam(570).unwrap();
        assert_eq!(wire(Some(&steam)), json!({"steam_app_id":570}));
        assert_eq!(UploadIdentity::optional(Some(&steam)).schema_version(), 1);
        let built = steam.clone().with_build("123").unwrap();
        assert_eq!(wire(Some(&built)), json!({"steam_app_id":570}));
        for (title, store, id) in [
            ("epic-Sugar", "epic", "Sugar"),
            ("gog-1207658924", "gog", "1207658924"),
            (
                "amazon-amzn1.adg.product.0001",
                "amazon",
                "amzn1.adg.product.0001",
            ),
        ] {
            let key = TitleKey::parse(title).unwrap();
            let fields = UploadIdentity::shared(&key).unwrap();
            assert_eq!(fields.schema_version(), 2);
            assert!(fields.valid(2) && !fields.valid(1));
            assert_eq!(
                serde_json::to_value(&fields).unwrap(),
                json!({"store":store,"store_app_id":id})
            );
            assert_eq!(fields.title(), Some(key));
        }
    }

    #[test]
    fn local_programs_and_spacewar_never_get_identity() {
        let local = TitleKey::parse(&format!("exe-{}", "a".repeat(64))).unwrap();
        let spacewar = TitleKey::steam(480).unwrap();
        for key in [&local, &spacewar] {
            assert!(UploadIdentity::shared(key).is_none());
            assert_eq!(wire(Some(key)), json!({"steam_app_id":null}));
        }
        assert_eq!(wire(None), json!({"steam_app_id":null}));
        assert!(UploadIdentity::default().valid(1));
        let forged: UploadIdentity = serde_json::from_value(json!({"steam_app_id":480})).unwrap();
        assert!(!forged.valid(1));
        let forged: UploadIdentity =
            serde_json::from_value(json!({"store":"local","store_app_id":"a".repeat(64)})).unwrap();
        assert!(!forged.valid(2));
        let steam_as_store: UploadIdentity =
            serde_json::from_value(json!({"store":"steam","store_app_id":"570"})).unwrap();
        assert!(!steam_as_store.valid(2));
        let half: UploadIdentity = serde_json::from_value(json!({"store":"epic"})).unwrap();
        assert!(!half.valid(2));
        let null: UploadIdentity =
            serde_json::from_value(json!({"store":null,"store_app_id":null})).unwrap();
        assert!(null.valid(2) && null.title().is_none());
    }
}
