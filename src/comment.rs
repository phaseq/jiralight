use crate::people::{self, Person};
use pulldown_cmark::{Event, Options, Parser, Tag};
use serde_json::{json, Value};

struct Frame {
    kind: &'static str,
    attrs: Value,
    nodes: Vec<Value>,
}

impl Frame {
    fn new(kind: &'static str, attrs: Value) -> Self {
        Self {
            kind,
            attrs,
            nodes: Vec::new(),
        }
    }

    fn finish(mut self) -> Value {
        if self.kind == "listItem" {
            let at = self
                .nodes
                .iter()
                .position(|node| {
                    !matches!(
                        node["type"].as_str(),
                        Some("text" | "mention" | "hardBreak")
                    )
                })
                .unwrap_or(self.nodes.len());
            if at > 0 || self.nodes.is_empty() {
                let inline: Vec<_> = self.nodes.drain(..at).collect();
                self.nodes
                    .insert(0, json!({"type": "paragraph", "content": inline}));
            }
        }
        if self.kind == "codeBlock" {
            let text: String = self
                .nodes
                .iter()
                .filter_map(|node| node["text"].as_str())
                .collect();
            let text = text.strip_suffix('\n').unwrap_or(&text);
            self.nodes = if text.is_empty() {
                Vec::new()
            } else {
                vec![json!({"type": "text", "text": text})]
            };
        }
        let mut node = json!({"type": self.kind, "content": self.nodes});
        if !self.attrs.is_null() {
            node["attrs"] = self.attrs;
        }
        node
    }
}

pub(crate) fn document(text: &str, chosen: &[Person], known: &[Person]) -> Value {
    let source = text.replace("\r\n", "\n").replace('\r', "\n");
    let candidates = people::candidates(chosen, known);
    let mut frames = vec![Frame::new("doc", Value::Null)];
    let mut marks = Vec::<Value>::new();
    let mut literal_depth = 0;
    for (event, range) in Parser::new_ext(&source, Options::ENABLE_STRIKETHROUGH).into_offset_iter()
    {
        let frame = frames.last_mut().unwrap();
        if literal_depth > 0 {
            match event {
                Event::Start(_) => literal_depth += 1,
                Event::End(_) => literal_depth -= 1,
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(tag) => {
                let (kind, attrs) = match tag {
                    Tag::Paragraph | Tag::HtmlBlock => ("paragraph", Value::Null),
                    Tag::Heading { level, .. } => ("heading", json!({"level": level as u8})),
                    Tag::BlockQuote(_) => ("blockquote", Value::Null),
                    Tag::CodeBlock(_) => ("codeBlock", Value::Null),
                    Tag::List(Some(order)) => ("orderedList", json!({"order": order})),
                    Tag::List(None) => ("bulletList", Value::Null),
                    Tag::Item => ("listItem", Value::Null),
                    Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } => {
                        let mark = match tag {
                            Tag::Emphasis => json!({"type": "em"}),
                            Tag::Strong => json!({"type": "strong"}),
                            Tag::Strikethrough => json!({"type": "strike"}),
                            Tag::Link { dest_url, .. }
                                if dest_url.starts_with("https://")
                                    || dest_url.starts_with("http://") =>
                            {
                                json!({"type": "link", "attrs": {"href": dest_url.as_ref()}})
                            }
                            _ => {
                                frame
                                    .nodes
                                    .push(json!({"type": "text", "text": &source[range]}));
                                literal_depth = 1;
                                continue;
                            }
                        };
                        marks.push(mark);
                        continue;
                    }
                    _ => {
                        frame
                            .nodes
                            .push(json!({"type": "text", "text": &source[range]}));
                        literal_depth = 1;
                        continue;
                    }
                };
                frames.push(Frame::new(kind, attrs));
            }
            Event::End(end) => {
                use pulldown_cmark::TagEnd::*;
                if matches!(end, Emphasis | Strong | Strikethrough | Link) {
                    marks.pop();
                } else {
                    let child = frames.pop().unwrap().finish();
                    frames.last_mut().unwrap().nodes.push(child);
                }
            }
            Event::Text(text) if frame.kind != "codeBlock" => {
                let mut nodes = people::inline(&text, &candidates);
                for node in &mut nodes {
                    if node["type"] == "text" && !marks.is_empty() {
                        node["marks"] = json!(marks);
                    }
                }
                frame.nodes.extend(nodes);
            }
            Event::Html(text) | Event::InlineHtml(text) | Event::Text(text) => {
                frame
                    .nodes
                    .push(json!({"type": "text", "text": text.as_ref()}));
            }
            Event::Code(text) => frame
                .nodes
                .push(json!({"type": "text", "text": text.as_ref(),
                "marks": [{"type": "code"}]})),
            Event::SoftBreak | Event::HardBreak => frame.nodes.push(json!({"type": "hardBreak"})),
            Event::Rule => frame.nodes.push(json!({"type": "rule"})),
            _ => {}
        }
    }
    let mut body = frames.pop().unwrap().finish();
    body["version"] = json!(1);
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_line_breaks_distinct_from_paragraphs_and_code() {
        let body = document("one\r\ntwo  \rthree\n\nfour\n\n```\na\n\nb\n```", &[], &[]);
        let blocks = body["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(
            blocks[0]["content"],
            json!([
                {"type": "text", "text": "one"}, {"type": "hardBreak"},
                {"type": "text", "text": "two"}, {"type": "hardBreak"},
                {"type": "text", "text": "three"}
            ])
        );
        assert_eq!(blocks[1]["content"][0]["text"], "four");
        assert_eq!(blocks[2]["content"][0]["text"], "a\n\nb");
    }
}
