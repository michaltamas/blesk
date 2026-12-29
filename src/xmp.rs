//! Photo settings in the XMP format used by Lightroom and Camera Raw.
//!
//! The document is kept whole: Blesk changes only the values it understands, and everything else (masks,
//! keywords, history) is written back the way it was found.

pub const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub const CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
pub const XAP: &str = "http://ns.adobe.com/xap/1.0/";
pub const TIFF: &str = "http://ns.adobe.com/tiff/1.0/";
pub const PHOTOSHOP: &str = "http://ns.adobe.com/photoshop/1.0/";
pub const DC: &str = "http://purl.org/dc/elements/1.1/";
/// Values only Blesk knows; it is just a name, nothing is ever fetched from there.
pub const BLESK: &str = "https://github.com/michaltamas/blesk/ns/1.0/";

#[derive(Debug, Clone, PartialEq)]
pub enum Kid {
    Node(Node),
    /// Text, comments and whitespace in their original form.
    Raw(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    /// Values stay the way they are in the file (with entities such as `&amp;`).
    attrs: Vec<(String, String)>,
    pub kids: Vec<Kid>,
}

impl Node {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), attrs: Vec::new(), kids: Vec::new() }
    }

    pub fn with(mut self, name: impl Into<String>, value: &str) -> Self {
        self.attrs.push((name.into(), escape(value)));
        self
    }

    pub fn holding(mut self, kids: impl IntoIterator<Item = Node>) -> Self {
        self.kids.extend(kids.into_iter().map(Kid::Node));
        self
    }

    pub fn saying(mut self, text: &str) -> Self {
        self.kids.push(Kid::Raw(escape(text)));
        self
    }

    /// A value written as an attribute or as an element of its own.
    pub fn prop(&self, name: &str) -> Option<String> {
        let a = self.attrs.iter().find(|a| a.0 == name).map(|a| unescape(&a.1));
        a.or_else(|| self.nodes().find(|n| n.name == name)?.text())
    }

    pub fn put(&mut self, name: &str, value: &str) {
        self.kids.retain(|k| !matches!(k, Kid::Node(n) if n.name == name));
        match self.attrs.iter_mut().find(|a| a.0 == name) {
            Some(a) => a.1 = escape(value),
            None => self.attrs.push((name.to_owned(), escape(value))),
        }
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.nodes().find(|n| n.name == name)
    }

    /// List items inside: either `li` directly, or the description within it.
    pub fn items(&self) -> Vec<&Node> {
        self.nodes()
            .flat_map(Node::nodes)
            .map(|li| li.nodes().next().filter(|d| d.name.ends_with(":Description")).unwrap_or(li))
            .collect()
    }

    fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.kids.iter().filter_map(|k| if let Kid::Node(n) = k { Some(n) } else { None })
    }

    pub fn text(&self) -> Option<String> {
        let mut out = String::new();
        for k in &self.kids {
            match k {
                Kid::Raw(t) if t.starts_with("<!--") => {}
                Kid::Raw(t) => match t.strip_prefix(CDATA) {
                    Some(t) => out += t.trim_end_matches("]]>"),
                    None => out += &unescape(t),
                },
                Kid::Node(_) => return None,
            }
        }
        Some(out.trim().to_owned())
    }

    fn write(&self, out: &mut String) {
        out.push('<');
        out.push_str(&self.name);
        for (k, v) in &self.attrs {
            // The same layout Adobe writes: each value on its own line.
            out.push_str(if self.attrs.len() > 1 { "\n   " } else { " " });
            out.push_str(&format!("{k}=\"{}\"", v.replace('"', "&quot;")));
        }
        if self.kids.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        for k in &self.kids {
            match k {
                Kid::Node(n) => n.write(out),
                Kid::Raw(t) => out.push_str(t),
            }
        }
        out.push_str(&format!("</{}>", self.name));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Doc {
    head: String,
    root: Node,
    /// Prefix and the namespace it stands for.
    spaces: Vec<(String, String)>,
}

/// Text in which special characters are written as they are.
const CDATA: &str = "<![CDATA[";

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out += &rest[..i];
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let c = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => name
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| name.strip_prefix('#')?.parse().ok())
                .and_then(char::from_u32),
        };
        match c {
            Some(c) => out.push(c),
            None => out += &rest[..=end],
        }
        rest = &rest[end + 1..];
    }
    out + rest
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

struct Parser<'a> {
    s: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.s[self.at..]
    }

    fn until(&mut self, end: &str) -> Option<&'a str> {
        let n = self.rest().find(end)? + end.len();
        let out = &self.rest()[..n];
        self.at += n;
        Some(out)
    }

    fn space(&mut self) {
        self.at += self.rest().len() - self.rest().trim_start().len();
    }

    fn name(&mut self) -> Option<String> {
        let r = self.rest();
        let n = r.find(|c: char| c.is_whitespace() || "=/><\"'".contains(c))?;
        self.at += n;
        (n > 0).then(|| r[..n].to_owned())
    }

    /// Reads from `<` to the end of the element including its content.
    fn node(&mut self, depth: usize) -> Option<Node> {
        if depth > 60 || !self.rest().starts_with('<') {
            return None;
        }
        self.at += 1;
        let mut n = Node { name: self.name()?, attrs: Vec::new(), kids: Vec::new() };
        loop {
            self.space();
            let r = self.rest();
            if r.starts_with("/>") {
                self.at += 2;
                return Some(n);
            }
            if r.starts_with('>') {
                self.at += 1;
                break;
            }
            let k = self.name()?;
            self.space();
            if !self.rest().starts_with('=') {
                return None;
            }
            self.at += 1;
            self.space();
            let quote = self.rest().chars().next().filter(|c| "\"'".contains(*c))?;
            self.at += 1;
            let v = self.until(&quote.to_string())?;
            n.attrs.push((k, v[..v.len() - 1].to_owned()));
        }
        loop {
            let r = self.rest();
            if r.starts_with("</") {
                self.at += 2;
                let end = self.name()?;
                self.space();
                if end != n.name || !self.rest().starts_with('>') {
                    return None;
                }
                self.at += 1;
                return Some(n);
            }
            let raw = if r.starts_with("<!--") {
                self.until("-->")?
            } else if r.starts_with("<?") {
                self.until("?>")?
            } else if r.starts_with(CDATA) {
                self.until("]]>")?
            } else if r.starts_with("<!") {
                return None;
            } else if r.starts_with('<') {
                n.kids.push(Kid::Node(self.node(depth + 1)?));
                continue;
            } else {
                let len = r.find('<')?;
                self.at += len;
                &r[..len]
            };
            n.kids.push(Kid::Raw(raw.to_owned()));
        }
    }
}

impl Doc {
    pub fn blank() -> Self {
        let text = format!(
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Blesk\">\n <rdf:RDF xmlns:rdf=\"{RDF}\">\n  \
             <rdf:Description rdf:about=\"\"/>\n </rdf:RDF>\n</x:xmpmeta>"
        );
        Self::parse(&text).unwrap_or_else(|| unreachable!("the built-in template is valid"))
    }

    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        Self::parse(std::str::from_utf8(b).ok()?.trim_end_matches('\0'))
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut p = Parser { s: text, at: 0 };
        // Leading <?xml …?> and <?xpacket …?> tags.
        loop {
            let r = p.rest();
            let n = r.len() - r.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}').len();
            p.at += n;
            if p.rest().starts_with("<?") {
                p.until("?>")?;
            } else if p.rest().starts_with("<!--") {
                p.until("-->")?;
            } else {
                break;
            }
        }
        let head = if text[..p.at].contains("<?xml ") { "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n" } else { "" };
        let root = p.node(0)?;
        let mut spaces = Vec::new();
        gather(&root, &mut spaces);
        let d = Self { head: head.to_owned(), root, spaces };
        (d.path().is_some()).then_some(d)
    }

    pub fn text(&self) -> String {
        let mut out = self.head.clone();
        self.root.write(&mut out);
        out
    }

    fn prefix(&self, ns: &str) -> Option<&str> {
        self.spaces.iter().find(|s| s.1 == ns).map(|s| s.0.as_str())
    }

    pub fn full(&self, ns: &str, name: &str) -> Option<String> {
        Some(format!("{}:{name}", self.prefix(ns)?))
    }

    /// Path to the RDF node that holds the descriptions: the root itself, or its child.
    fn path(&self) -> Option<Option<usize>> {
        let rdf = self.full(RDF, "RDF")?;
        if self.root.name == rdf {
            return Some(None);
        }
        let at = self.root.kids.iter().position(|k| matches!(k, Kid::Node(n) if n.name == rdf))?;
        Some(Some(at))
    }

    fn rdf(&self) -> &Node {
        match self.path().flatten().map(|i| &self.root.kids[i]) {
            Some(Kid::Node(n)) => n,
            _ => &self.root,
        }
    }

    fn descriptions(&self) -> impl Iterator<Item = &Node> {
        let name = self.full(RDF, "Description").unwrap_or_default();
        self.rdf().nodes().filter(move |n| n.name == name)
    }

    fn descriptions_mut(&mut self) -> Vec<&mut Node> {
        let name = self.full(RDF, "Description").unwrap_or_default();
        let at = self.path().flatten();
        let rdf = match at {
            Some(i) => match &mut self.root.kids[i] {
                Kid::Node(n) => n,
                Kid::Raw(_) => return Vec::new(),
            },
            None => &mut self.root,
        };
        let nodes = rdf.kids.iter_mut().filter_map(|k| if let Kid::Node(n) = k { Some(n) } else { None });
        nodes.filter(|n| n.name == name).collect()
    }

    pub fn get(&self, ns: &str, name: &str) -> Option<String> {
        let full = self.full(ns, name)?;
        self.descriptions().find_map(|d| {
            let a = d.attrs.iter().find(|a| a.0 == full).map(|a| unescape(&a.1));
            a.or_else(|| d.nodes().find(|n| n.name == full)?.text())
        })
    }

    /// List items, for example curve points.
    pub fn list(&self, ns: &str, name: &str) -> Option<Vec<String>> {
        let full = self.full(ns, name)?;
        let li = self.full(RDF, "li")?;
        let node = self.descriptions().find_map(|d| d.nodes().find(|n| n.name == full))?;
        let items = node.nodes().flat_map(Node::nodes).filter(|n| n.name == li);
        Some(items.filter_map(Node::text).collect())
    }

    /// Does the document have the value, whatever its shape? An empty list does not count.
    pub fn has(&self, ns: &str, name: &str) -> bool {
        let Some(full) = self.full(ns, name) else { return false };
        self.descriptions().any(|d| {
            d.attrs.iter().any(|a| a.0 == full && !a.1.is_empty())
                || d.nodes().any(|n| n.name == full && n.nodes().any(|k| k.nodes().next().is_some()))
        })
    }

    /// A whole nested value, for example the list of masks.
    pub fn node(&self, ns: &str, name: &str) -> Option<&Node> {
        let full = self.full(ns, name)?;
        self.descriptions().find_map(|d| d.child(&full))
    }

    /// Replaces or adds a nested value. Its name must already have the right prefix.
    pub fn set_node(&mut self, node: Node) {
        for d in self.descriptions_mut() {
            d.attrs.retain(|a| a.0 != node.name);
            if let Some(k) = d.kids.iter_mut().find(|k| matches!(k, Kid::Node(n) if n.name == node.name)) {
                *k = Kid::Node(node);
                return;
            }
        }
        let start = node.name.split(':').next().map(|p| format!("{p}:")).unwrap_or_default();
        let mut all = self.descriptions_mut();
        let at = all.iter().position(|d| d.attrs.iter().any(|a| a.0.starts_with(&start))).unwrap_or(0);
        if let Some(d) = all.get_mut(at) {
            d.kids.push(Kid::Node(node));
        }
    }

    /// The start of names in the group, for example "dc:"; the group is added when the document does not have it.
    fn group(&mut self, ns: &str) -> String {
        if self.full(ns, "").is_none() {
            self.set(ns, "_", "");
            self.remove(ns, "_");
        }
        self.full(ns, "").unwrap_or_default()
    }

    /// Writes a list of texts; an empty one is removed. `kind` is Seq, Bag or Alt (the same text in languages).
    pub fn set_list(&mut self, ns: &str, name: &str, kind: &str, items: &[String]) {
        if items.is_empty() {
            return self.remove(ns, name);
        }
        let (own, r) = (self.group(ns), self.group(RDF));
        let li = items.iter().map(|t| {
            let li = Node::new(format!("{r}li")).saying(t);
            if kind == "Alt" { li.with("xml:lang", "x-default") } else { li }
        });
        let list = Node::new(format!("{r}{kind}")).holding(li);
        self.set_node(Node::new(format!("{own}{name}")).holding([list]));
    }

    /// Takes over values of one group from another document, except those whose name `skip` refuses.
    pub fn overlay(&mut self, other: &Doc, ns: &str, skip: impl Fn(&str) -> bool) {
        let Some(from) = other.full(ns, "") else { return };
        let own = self.group(ns);
        for d in other.descriptions() {
            for (k, v) in &d.attrs {
                if let Some(name) = k.strip_prefix(&from).filter(|n| !skip(n)) {
                    self.set(ns, name, &unescape(v));
                }
            }
            for n in d.nodes() {
                let Some(name) = n.name.strip_prefix(&from).filter(|n| !skip(n)) else { continue };
                match n.text().filter(|t| !t.is_empty()) {
                    Some(t) => self.set(ns, name, &t),
                    None => self.set_node(Node { name: format!("{own}{name}"), ..n.clone() }),
                }
            }
        }
    }

    /// Deletes all values of one group.
    pub fn clear(&mut self, ns: &str) {
        let Some(p) = self.prefix(ns).map(|p| format!("{p}:")) else { return };
        for d in self.descriptions_mut() {
            d.attrs.retain(|a| !a.0.starts_with(&p));
            d.kids.retain(|k| !matches!(k, Kid::Node(n) if n.name.starts_with(&p)));
        }
    }

    /// Moves in the values of another document that are missing here (the split form in JPG).
    pub fn absorb(&mut self, other: &Doc) {
        let mut add = Vec::new();
        for d in other.descriptions() {
            for n in d.nodes() {
                add.push(n.clone());
            }
            for (k, v) in d.attrs.iter().filter(|a| !a.0.starts_with("xmlns:") && !a.0.starts_with("rdf:")) {
                add.push(Node { name: k.clone(), attrs: Vec::new(), kids: vec![Kid::Raw(v.clone())] });
            }
        }
        let known: Vec<_> = other.spaces.iter().filter(|s| !self.spaces.contains(s)).cloned().collect();
        if let Some(d) = self.descriptions_mut().into_iter().next() {
            d.attrs.extend(known.iter().map(|(p, u)| (format!("xmlns:{p}"), escape(u))));
            d.kids.extend(add.into_iter().map(Kid::Node));
        }
        self.spaces.extend(known);
    }

    /// Takes nested values out into a separate document until the main one drops below `limit` bytes.
    pub fn split(&mut self, limit: usize) -> Option<Doc> {
        let mut out = Vec::new();
        while self.text().len() > limit {
            let mut best: Option<(usize, usize, usize)> = None;
            for (i, d) in self.descriptions_mut().into_iter().enumerate() {
                for (j, k) in d.kids.iter().enumerate() {
                    if let Kid::Node(n) = k {
                        let mut t = String::new();
                        n.write(&mut t);
                        if best.is_none_or(|b| t.len() > b.2) {
                            best = Some((i, j, t.len()));
                        }
                    }
                }
            }
            let (i, j, _) = best?;
            let mut all = self.descriptions_mut();
            out.push(all[i].kids.remove(j));
        }
        let mut doc = Doc::blank();
        let spaces: Vec<_> = self.spaces.iter().filter(|s| s.0 != "x" && s.0 != "rdf").cloned().collect();
        let d = doc.descriptions_mut().into_iter().next()?;
        d.attrs.extend(spaces.iter().map(|(p, u)| (format!("xmlns:{p}"), escape(u))));
        d.kids = out;
        doc.spaces.extend(spaces);
        Some(doc)
    }

    pub fn set(&mut self, ns: &str, name: &str, value: &str) {
        let value = escape(value);
        if let Some(full) = self.full(ns, name) {
            for d in self.descriptions_mut() {
                if let Some(a) = d.attrs.iter_mut().find(|a| a.0 == full) {
                    a.1 = value;
                    return;
                }
                for k in &mut d.kids {
                    if let Kid::Node(n) = k
                        && n.name == full
                    {
                        n.kids = vec![Kid::Raw(value)];
                        n.attrs.clear();
                        return;
                    }
                }
            }
        }
        let known = self.prefix(ns).map(str::to_owned);
        let prefix = known.clone().unwrap_or_else(|| {
            let usual = match ns {
                CRS => "crs",
                XAP => "xmp",
                TIFF => "tiff",
                DC => "dc",
                BLESK => "blesk",
                _ => "photoshop",
            };
            // The prefix may be taken by another namespace.
            let mut p = usual.to_owned();
            while self.spaces.iter().any(|s| s.0 == p) {
                p.push('_');
            }
            p
        });
        self.spaces.push((prefix.clone(), ns.to_owned()));
        let decl = format!("xmlns:{prefix}");
        let mut all = self.descriptions_mut();
        // Preferably where values of the same group already are.
        let start = format!("{prefix}:");
        let at = all.iter().position(|d| d.attrs.iter().any(|a| a.0.starts_with(&start))).unwrap_or(0);
        if let Some(d) = all.get_mut(at) {
            if !d.attrs.iter().any(|a| a.0 == decl) {
                d.attrs.insert(0, (decl, ns.to_owned()));
            }
            d.attrs.push((format!("{prefix}:{name}"), value));
        } else {
            drop(all);
            self.add_description(vec![(decl, ns.to_owned()), (format!("{prefix}:{name}"), value)]);
        }
    }

    fn add_description(&mut self, mut attrs: Vec<(String, String)>) {
        let (Some(name), Some(about)) = (self.full(RDF, "Description"), self.full(RDF, "about")) else { return };
        attrs.insert(0, (about, String::new()));
        let node = Kid::Node(Node { name, attrs, kids: Vec::new() });
        match self.path().flatten() {
            Some(i) => {
                if let Kid::Node(n) = &mut self.root.kids[i] {
                    n.kids.push(node);
                }
            }
            None => self.root.kids.push(node),
        }
    }

    pub fn remove(&mut self, ns: &str, name: &str) {
        let Some(full) = self.full(ns, name) else { return };
        for d in self.descriptions_mut() {
            d.attrs.retain(|a| a.0 != full);
            d.kids.retain(|k| !matches!(k, Kid::Node(n) if n.name == full));
        }
    }
}

fn gather(n: &Node, out: &mut Vec<(String, String)>) {
    for (k, v) in &n.attrs {
        if let Some(p) = k.strip_prefix("xmlns:")
            && !out.iter().any(|s| s.0 == p)
        {
            out.push((p.to_owned(), unescape(v)));
        }
    }
    n.nodes().for_each(|k| gather(k, out));
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shaped after Camera Raw 14, the values are made up.
    const SAMPLE: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   xmp:Rating="3"
   crs:Exposure2012="+0.40">
   <dc:subject><rdf:Bag><rdf:li>sea &amp; mountains</rdf:li></rdf:Bag></dc:subject>
   <crs:ToneCurvePV2012>
    <rdf:Seq>
     <rdf:li>0, 0</rdf:li>
     <rdf:li>255, 240</rdf:li>
    </rdf:Seq>
   </crs:ToneCurvePV2012>
   <crs:Look><rdf:Description crs:Name="Adobe Color" crs:Exposure2012="+9"/></crs:Look>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;

    #[test]
    fn reads_what_lightroom_wrote() {
        let d = Doc::parse(SAMPLE).unwrap();
        assert_eq!(d.get(CRS, "Exposure2012").as_deref(), Some("+0.40"));
        assert_eq!(d.get(XAP, "Rating").as_deref(), Some("3"));
        assert_eq!(d.list(CRS, "ToneCurvePV2012").unwrap(), ["0, 0", "255, 240"]);
        assert_eq!(d.get(CRS, "Name"), None, "a nested value is not a photo setting");
        assert!(d.has(CRS, "Look") || d.get(CRS, "Look").is_none());
        // Without a change the same is written back.
        assert_eq!(Doc::parse(&d.text()).unwrap(), d);
        let squash = |s: &str| s.split_whitespace().collect::<String>();
        assert_eq!(squash(&d.text()), squash(SAMPLE));
    }

    #[test]
    fn changes_only_what_it_should() {
        let mut d = Doc::parse(SAMPLE).unwrap();
        d.set(CRS, "Exposure2012", "-1.00");
        d.set(CRS, "Contrast2012", "+20");
        d.set(TIFF, "Orientation", "6");
        d.set(XAP, "Rating", "5");
        let d = Doc::parse(&d.text()).unwrap();
        for (ns, k, v) in [(CRS, "Exposure2012", "-1.00"), (CRS, "Contrast2012", "+20"), (TIFF, "Orientation", "6"), (XAP, "Rating", "5")] {
            assert_eq!(d.get(ns, k).as_deref(), Some(v));
        }
        let t = d.text();
        assert!(t.contains("sea &amp; mountains") && t.contains(r#"crs:Exposure2012="+9""#));
        let mut d = d;
        d.remove(CRS, "ToneCurvePV2012");
        assert!(!d.has(CRS, "ToneCurvePV2012") && d.list(CRS, "ToneCurvePV2012").is_none());
    }

    #[test]
    fn several_descriptions_and_odd_texts() {
        let t = format!(
            "<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='{RDF}'>\
             <rdf:Description rdf:about='uuid:1' xmlns:tiff='{TIFF}' tiff:Model='E-M1'/>\
             <rdf:Description rdf:about='uuid:1' xmlns:xmp='{XAP}' xmp:Rating='2' xmp:Label='Café 📷 &#x1F305; &#169; &amp;'>\
             <xmp:Nickname><![CDATA[a <b>raw</b> note]]></xmp:Nickname></rdf:Description></rdf:RDF></x:xmpmeta>"
        );
        let mut d = Doc::parse(&t).unwrap();
        d.set(XAP, "Rating", "4");
        d.set(TIFF, "Orientation", "6");
        let text = d.text();
        let d = Doc::parse(&text).unwrap();
        for (ns, k, v) in [
            (TIFF, "Model", "E-M1"), (XAP, "Rating", "4"), (TIFF, "Orientation", "6"),
            (XAP, "Label", "Café 📷 🌅 © &"), (XAP, "Nickname", "a <b>raw</b> note"),
        ] {
            assert_eq!(d.get(ns, k).as_deref(), Some(v), "{k}");
        }
        assert!(text.contains("uuid:1") && text.matches("Rating").count() == 1);
    }

    #[test]
    fn other_shapes_and_nonsense() {
        // Values as separate elements and a different prefix.
        let t = format!(
            "<?xpacket begin=\"\u{feff}\" id=\"x\"?><r:RDF xmlns:r=\"{RDF}\" xmlns:c='{CRS}'><r:Description r:about=''>\
             <c:Exposure2012>1.5</c:Exposure2012></r:Description></r:RDF><?xpacket end=\"w\"?>"
        );
        let mut d = Doc::parse(&t).unwrap();
        assert_eq!(d.get(CRS, "Exposure2012").as_deref(), Some("1.5"));
        d.set(CRS, "Exposure2012", "2");
        d.set(CRS, "Tint", "+3");
        let d = Doc::parse(&d.text()).unwrap();
        assert_eq!((d.get(CRS, "Exposure2012").as_deref(), d.get(CRS, "Tint").as_deref()), (Some("2"), Some("+3")));
        let mut b = Doc::blank();
        b.set(CRS, "Tint", "a\"<&");
        assert_eq!(Doc::parse(&b.text()).unwrap().get(CRS, "Tint").as_deref(), Some("a\"<&"));
        for bad in ["", "<", "<a", "<a b>", "<a></b>", "nothing", "<a/>", "<!DOCTYPE x><a/>", &"<a>".repeat(500)] {
            assert!(Doc::parse(bad).is_none(), "{bad}");
        }
        for i in 0..SAMPLE.len() {
            let _ = Doc::parse(&SAMPLE[..i]);
        }
    }
}
