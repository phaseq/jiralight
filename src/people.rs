use crate::{Client, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// People who can be mentioned, loaded once per session.
#[derive(Default)]
pub(crate) struct People {
    list: OnceLock<Vec<Person>>,
    loading: Mutex<()>,
}

#[derive(Clone)]
pub(crate) struct Person {
    pub id: String,
    pub name: String,
}

impl People {
    /// Returns the site's active people sorted by name. The first call loads them.
    pub fn load(&self, client: &Client) -> Result<Value> {
        let list = match self.list.get() {
            Some(list) => list,
            None => {
                let _loading = self
                    .loading
                    .lock()
                    .map_err(|_| "Could not load Jira users.")?;
                match self.list.get() {
                    Some(list) => list,
                    None => {
                        let fetched = fetch(client)?;
                        self.list.get_or_init(|| fetched)
                    }
                }
            }
        };
        Ok(list
            .iter()
            .map(|person| json!({"id": person.id, "name": person.name}))
            .collect())
    }

    /// People loaded so far. Empty until the first load finishes.
    pub fn known(&self) -> &[Person] {
        self.list.get().map(Vec::as_slice).unwrap_or_default()
    }
}

fn fetch(client: &Client) -> Result<Vec<Person>> {
    const PAGE: usize = 1000;
    let profile = client.json("GET", "rest/api/3/myself", &[], None)?;
    let me = profile["accountId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("Jira did not identify your account.")?
        .to_owned();
    let mut people = Vec::new();
    let mut start = 0;
    // Jira can return short pages after permission filtering, so stop at an empty page.
    for _ in 0..100 {
        let page = client.json(
            "GET",
            "rest/api/3/users/search",
            &[
                ("startAt", &start.to_string()),
                ("maxResults", &PAGE.to_string()),
            ],
            None,
        )?;
        let users = page
            .as_array()
            .ok_or("Jira returned an unreadable user list.")?;
        if users.is_empty() {
            break;
        }
        start += users.len();
        // Leave out deactivated accounts, apps, and service desk customers.
        people.extend(
            users
                .iter()
                .filter(|user| user["active"] == true && user["accountType"] == "atlassian")
                .filter_map(|user| {
                    Some(Person {
                        id: user["accountId"]
                            .as_str()
                            .filter(|id| !id.is_empty())?
                            .into(),
                        name: user["displayName"]
                            .as_str()
                            .filter(|name| !name.is_empty())?
                            .into(),
                    })
                }),
        );
    }
    // The current user comes first, then everyone else by name.
    people.sort_by_cached_key(|person| (person.id != me, person.name.to_lowercase()));
    Ok(people)
}

/// Builds a Jira document with one paragraph per line. "@Name" becomes a mention
/// when it names one of `chosen` or exactly one known person.
pub(crate) fn document(text: &str, chosen: &[Person], known: &[Person]) -> Value {
    let candidates = candidates(chosen, known);
    let paragraphs: Vec<_> = text
        .lines()
        .map(|line| {
            let content = inline(line, &candidates);
            if content.is_empty() {
                json!({"type": "paragraph"})
            } else {
                json!({"type": "paragraph", "content": content})
            }
        })
        .collect();
    json!({"type": "doc", "version": 1, "content": paragraphs})
}

pub(crate) fn candidates<'a>(chosen: &'a [Person], known: &'a [Person]) -> Vec<&'a Person> {
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for person in known {
        *uses.entry(&person.name).or_default() += 1;
    }
    // Chosen people come first. Known names shared by several people stay plain text.
    let mut candidates: Vec<&Person> = chosen
        .iter()
        .chain(
            known
                .iter()
                .filter(|person| uses[person.name.as_str()] == 1),
        )
        .filter(|person| !person.name.is_empty())
        .collect();
    // Prefer the longest name, so "@Alex Smith" is not read as "@Alex".
    candidates.sort_by_key(|person| std::cmp::Reverse(person.name.len()));
    candidates
}

pub(crate) fn inline(line: &str, candidates: &[&Person]) -> Vec<Value> {
    let mut content = Vec::new();
    let mut plain = String::new();
    let mut rest = line;
    while let Some(at) = rest.find('@') {
        plain.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let starts_word = plain
            .chars()
            .last()
            .is_none_or(|c| c.is_whitespace() || "([{\"'".contains(c));
        let person = candidates.iter().find(|person| {
            after.starts_with(person.name.as_str())
                && after[person.name.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric())
        });
        match person.filter(|_| starts_word) {
            Some(person) => {
                if !plain.is_empty() {
                    content.push(json!({"type": "text", "text": std::mem::take(&mut plain)}));
                }
                content.push(json!({"type": "mention", "attrs": {
                    "id": person.id, "text": format!("@{}", person.name)
                }}));
                rest = &after[person.name.len()..];
            }
            None => {
                plain.push('@');
                rest = after;
            }
        }
    }
    plain.push_str(rest);
    if !plain.is_empty() {
        content.push(json!({"type": "text", "text": plain}));
    }
    content
}
