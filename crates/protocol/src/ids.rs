//! Newtype identifiers for protocol domains (serde-transparent strings).

use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }
    };
}

id_type!(SessionId);
id_type!(TurnId);
id_type!(ApprovalId);
id_type!(QuestionId);
id_type!(ToolCallId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_roundtrip_as_plain_strings() {
        let session = SessionId::new("s1");
        assert_eq!(serde_json::to_string(&session).unwrap(), "\"s1\"");
        assert_eq!(
            serde_json::from_str::<SessionId>("\"s1\"").unwrap(),
            session
        );
        let turn = TurnId::from("t1");
        assert_eq!(turn.as_str(), "t1");
        assert_eq!(turn.to_string(), "t1");
        let approval = ApprovalId::from(String::from("a1"));
        assert_eq!(approval.0, "a1");
        let question = QuestionId::new("q1");
        assert_eq!(question.as_str(), "q1");
        let call = ToolCallId::new("call_1");
        assert_eq!(call, ToolCallId::from("call_1"));
    }
}
