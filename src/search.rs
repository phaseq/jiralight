use crate::{board_columns, board_row, string, Client, Result};
use serde_json::{json, Value};

/// Matches shown for one search. A longer list is better narrowed than paged.
const LIMIT: usize = 100;

impl Client {
    /// Finds issues for what the user typed. An issue key, an issue's address, or a number
    /// in the board's project opens that issue. Everything else, including a key that
    /// does not exist, such as "UTF-8", searches the text of all issues the user can see.
    ///
    /// `edited` lists the IDs of issues changed since the search, so that Jira returns their
    /// current values. Its search index lags behind edits.
    pub(crate) fn search(&self, data: &Value) -> Result<Value> {
        let text = string(data, "text")?.trim();
        let fields = self.field_map()?;
        let columns = board_columns(&fields);
        let reply = |issues: &[Value], exact: bool, more: bool| {
            let rows: Vec<_> = issues
                .iter()
                .map(|issue| board_row(issue, &fields))
                .collect();
            json!({"issues": rows, "can_edit_points": fields.points.is_some(),
                   "exact": exact, "more": more})
        };
        let (words, projects) = split_projects(text);
        if let Some(key) = self.typed_key(text).filter(|_| projects.is_empty()) {
            let path = format!("rest/api/3/issue/{key}");
            match self.json("GET", &path, &[("fields", &columns.join(","))], None) {
                Ok(issue) => return Ok(reply(&[issue], true, false)),
                Err(error) if error.starts_with("Jira returned HTTP 404") => {}
                Err(error) => return Err(error),
            }
        }
        let jql =
            text_jql(&words, &projects).ok_or("Enter an issue number or words to search for.")?;
        let mut body = json!({"jql": jql, "fields": columns, "maxResults": LIMIT});
        let edited: Vec<u64> = data["edited"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str()?.parse().ok())
            .take(50)
            .collect();
        if !edited.is_empty() {
            body["reconcileIssues"] = json!(edited);
        }
        let page = self.json("POST", "rest/api/3/search/jql", &[], Some(body))?;
        let issues = page["issues"]
            .as_array()
            .ok_or("Jira returned an unreadable issue list.")?;
        let more = page["nextPageToken"]
            .as_str()
            .is_some_and(|token| !token.is_empty());
        Ok(reply(issues, false, more))
    }

    /// The issue key that the text names, if any.
    fn typed_key(&self, text: &str) -> Option<String> {
        let address = format!("{}/browse/", self.site);
        let text = match text.strip_prefix(&address) {
            Some(rest) => rest.split(['?', '#', '/']).next()?,
            None => text,
        };
        let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        if is_number(text) {
            return Some(format!("{}-{text}", self.project_key()?));
        }
        let (project, number) = text.split_once('-')?;
        (project.starts_with(|c: char| c.is_ascii_alphabetic())
            && project
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && is_number(number))
        .then(|| text.to_ascii_uppercase())
    }

    /// The key of the board's project, looked up once. A board can also belong to a person.
    pub(crate) fn project_key(&self) -> Option<&str> {
        if self.project.get().is_none() {
            let path = format!("rest/agile/1.0/board/{}", self.board);
            let board = self.json("GET", &path, &[], None).ok()?;
            let key = board.pointer("/location/projectKey")?.as_str()?;
            let _ = self.project.set(key.to_owned());
        }
        self.project.get().map(String::as_str)
    }
}

/// Takes `project:KEY` terms out of the text, outside quotation marks. A term whose key
/// has other characters than letters, digits, and underscores stays in the text.
fn split_projects(text: &str) -> (String, Vec<String>) {
    let mut projects: Vec<String> = Vec::new();
    let mut parts = Vec::new();
    for (index, part) in text.split('"').enumerate() {
        if index % 2 == 1 {
            parts.push(part.to_owned());
            continue;
        }
        let mut kept = Vec::new();
        for word in part.split_whitespace() {
            let key = word
                .get(..8)
                .filter(|prefix| prefix.eq_ignore_ascii_case("project:"))
                .map(|_| &word[8..])
                .filter(|key| {
                    key.starts_with(|c: char| c.is_ascii_alphabetic())
                        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                });
            match key {
                Some(key) => {
                    let key = key.to_ascii_uppercase();
                    if !projects.contains(&key) {
                        projects.push(key);
                    }
                }
                None => kept.push(word),
            }
        }
        // Keep a space beside each quotation mark, so words stay apart from phrases.
        let (before, after) = (
            part.starts_with(char::is_whitespace),
            part.ends_with(char::is_whitespace),
        );
        parts.push(format!(
            "{}{}{}",
            if before { " " } else { "" },
            kept.join(" "),
            if after { " " } else { "" }
        ));
    }
    (parts.join("\""), projects)
}

/// Builds a query for issues that contain every word, or quoted phrase, of the text,
/// within the projects if any.
/// Jira matches whole words, so each plain word also matches as a prefix. The unprefixed
/// form stays because Jira only finds other inflections of a word without a wildcard.
fn text_jql(text: &str, projects: &[String]) -> Option<String> {
    let mut clauses = Vec::new();
    if !projects.is_empty() {
        let keys: Vec<String> = projects.iter().map(|key| format!("\"{key}\"")).collect();
        clauses.push(format!("project in ({})", keys.join(", ")));
    }
    // Every second part is inside quotation marks. A backslash cannot be searched for.
    for (index, part) in text.replace('\\', " ").split('"').enumerate() {
        let terms: Vec<&str> = if index % 2 == 1 {
            vec![part.trim()]
        } else {
            part.split_whitespace().collect()
        };
        for term in terms {
            if !term.contains(char::is_alphanumeric) {
                continue;
            }
            // Inside a phrase, the search syntax has no other special characters.
            let term = term.replace(char::is_control, " ");
            let phrase = format!(r#"text ~ "\"{term}\"""#);
            let plain = term.chars().all(|c| c.is_alphanumeric() || c == '_');
            clauses.push(if index % 2 == 0 && plain {
                // A bare AND, OR, or NOT would be an operator, so the word stays quoted.
                format!(r#"({phrase} OR text ~ "{term}*")"#)
            } else {
                phrase
            });
        }
    }
    (!clauses.is_empty()).then(|| format!("{} ORDER BY updated DESC", clauses.join(" AND ")))
}

#[cfg(test)]
mod tests {
    use super::{split_projects, text_jql};

    #[test]
    fn words_match_as_prefixes_and_phrases_stay_exact() {
        assert_eq!(
            text_jql(r#"tool "rest milling""#, &[]).unwrap(),
            r#"(text ~ "\"tool\"" OR text ~ "tool*") AND text ~ "\"rest milling\"" ORDER BY updated DESC"#
        );
    }

    #[test]
    fn typed_syntax_cannot_change_the_query() {
        assert_eq!(
            text_jql(r#"a::b*" OR key = X\" "#, &[]).unwrap(),
            r#"text ~ "\"a::b*\"" AND text ~ "\"OR key = X\"" ORDER BY updated DESC"#
        );
        assert_eq!(text_jql(r#" "" -- \ "#, &[]), None);
    }

    #[test]
    fn project_terms_limit_the_search() {
        let (words, projects) = split_projects(r#"tool Project:cut "project:x y" project:a-b"#);
        assert_eq!(words, r#"tool "project:x y" project:a-b"#);
        assert_eq!(projects, ["CUT"]);
        assert_eq!(
            text_jql("", &projects).unwrap(),
            r#"project in ("CUT") ORDER BY updated DESC"#
        );
        assert_eq!(text_jql("", &[]), None);
    }
}
