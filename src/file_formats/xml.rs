use super::*;

#[derive(Default)]
pub(super) struct XmlNode {
    pub(super) name: String,
    pub(super) text: String,
    pub(super) children: Vec<XmlNode>,
    pub(super) attributes: HashMap<String, String>,
}

impl XmlNode {
    pub(super) fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).map(String::as_str)
    }

    pub(super) fn child_text(&self, name: &str) -> Option<&str> {
        self.children
            .iter()
            .find(|child| child.name == name)
            .map(|child| child.text.trim())
    }

    pub(super) fn descendants<'a>(&'a self, name: &str, output: &mut Vec<&'a XmlNode>) {
        if self.name == name {
            output.push(self);
        }
        for child in &self.children {
            child.descendants(name, output);
        }
    }
}

fn decode_xml_text(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub(super) fn parse_xml_tree(text: &str) -> Result<XmlNode, String> {
    let mut roots = Vec::<XmlNode>::new();
    let mut stack = Vec::<XmlNode>::new();
    let mut rest = text.trim_start_matches('\u{feff}');
    while !rest.is_empty() {
        let Some(tag_start) = rest.find('<') else {
            if let Some(node) = stack.last_mut() {
                node.text.push_str(&decode_xml_text(rest));
            }
            break;
        };
        if tag_start > 0
            && let Some(node) = stack.last_mut()
        {
            node.text.push_str(&decode_xml_text(&rest[..tag_start]));
        }
        rest = &rest[tag_start..];
        if rest.starts_with("<!--") {
            let Some(end) = rest.find("-->") else {
                return Err("Unterminated XML comment".into());
            };
            rest = &rest[end + 3..];
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let Some(end) = rest.find("]]>") else {
                return Err("Unterminated XML CDATA section".into());
            };
            if let Some(node) = stack.last_mut() {
                node.text.push_str(&rest[9..end]);
            }
            rest = &rest[end + 3..];
            continue;
        }
        let Some(tag_end) = rest.find('>') else {
            return Err("Unterminated XML tag".into());
        };
        let raw = rest[1..tag_end].trim();
        rest = &rest[tag_end + 1..];
        if raw.starts_with('?') || raw.starts_with('!') {
            continue;
        }
        if let Some(closing) = raw.strip_prefix('/') {
            let name = closing.split_whitespace().next().unwrap_or("");
            let name = name.rsplit(':').next().unwrap_or(name);
            let Some(node) = stack.pop() else {
                return Err("Unexpected XML closing tag".into());
            };
            if node.name != name {
                return Err(format!("Mismatched XML closing tag: {name}"));
            }
            if let Some(parent) = stack.last_mut() {
                parent.children.push(node);
            } else {
                roots.push(node);
            }
            continue;
        }
        let self_closing = raw.ends_with('/');
        let tag_content = raw.trim_end_matches('/');
        let name = tag_content
            .split_whitespace()
            .next()
            .unwrap_or("")
            .rsplit(':')
            .next()
            .unwrap_or("");
        if name.is_empty() {
            return Err("Empty XML element name".into());
        }
        let attributes = parse_xml_attributes(tag_content, name);
        let node = XmlNode {
            name: name.to_owned(),
            attributes,
            ..Default::default()
        };
        if self_closing {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(node);
            } else {
                roots.push(node);
            }
        } else {
            stack.push(node);
        }
    }
    if !stack.is_empty() {
        return Err("Unclosed XML element".into());
    }
    if roots.len() != 1 {
        return Err("XML document must have one root element".into());
    }
    Ok(roots.remove(0))
}

fn parse_xml_attributes(tag: &str, local_name: &str) -> HashMap<String, String> {
    let mut result = HashMap::new();
    let Some(name_end) = tag.find(char::is_whitespace) else {
        return result;
    };
    let bytes = tag.as_bytes();
    let mut cursor = name_end;
    while cursor < bytes.len() {
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let key_start = cursor;
        while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() && bytes[cursor] != b'='
        {
            cursor += 1;
        }
        if cursor == key_start {
            break;
        }
        let key = &tag[key_start..cursor];
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'=' {
            break;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || !matches!(bytes[cursor], b'\'' | b'"') {
            break;
        }
        let quote = bytes[cursor];
        cursor += 1;
        let value_start = cursor;
        while cursor < bytes.len() && bytes[cursor] != quote {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            break;
        }
        let value = decode_xml_text(&tag[value_start..cursor]);
        cursor += 1;
        let local_key = key.rsplit(':').next().unwrap_or(key);
        if !local_key.is_empty() && local_key != local_name {
            result.insert(local_key.to_owned(), value);
        }
    }
    result
}
