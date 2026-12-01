use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Party {
    owner: String,
    members: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "cmd")]
pub(crate) enum PartyUpdate {
    #[serde(rename = "pa")]
    Joined { owner: String, ul: Vec<String> },
    #[serde(rename = "pr")]
    Removed { owner: String, unm: String },
    #[serde(rename = "pp")]
    Promoted { owner: String },
    #[serde(rename = "pc")]
    Disbanded,
}

impl Party {
    pub(crate) fn apply(&mut self, update: PartyUpdate, username: &str) {
        match update {
            PartyUpdate::Joined { owner, ul } => {
                if self.owner.is_empty() {
                    self.owner = owner;
                }
                self.members.extend(
                    ul.into_iter()
                        .filter(|name| !name.eq_ignore_ascii_case(username))
                        .map(|name| name.to_lowercase()),
                );
            }
            PartyUpdate::Removed { unm, .. } if unm.eq_ignore_ascii_case(username) => {
                *self = Self::default();
            }
            PartyUpdate::Removed { owner, unm } => {
                self.owner = owner;
                if let Some(index) = self
                    .members
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(&unm))
                {
                    self.members.remove(index);
                }
            }
            PartyUpdate::Promoted { owner } => self.owner = owner,
            PartyUpdate::Disbanded => *self = Self::default(),
        }
    }
}
