//! Confluence storage ⇄ 可编辑 HTML 的无损往返转换。
//!
//! 宏、图片、页面链接等 `ac:` / `ri:` 元素替换为不可编辑的占位块（`<!--seevon:N-->`），
//! 原文保存在 `fragments` 中；保存时按编号精确还原并校验 XML 完整性。

use std::sync::LazyLock;

use quick_xml::Reader;
use quick_xml::events::Event;
use regex::Regex;
use seevon_core::{Error, Result};
use serde::Serialize;

use crate::storage::{Doc, TokKind, escape_text};
use crate::text::{attr, readable_lines};

static MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<!--seevon:(\d+)-->").unwrap());

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Editable {
    pub html: String,
    pub fragments: Vec<String>,
    pub users: Vec<String>,
}

const VOID_ELEMENTS: &[&str] = &["br", "hr", "img", "col", "wbr", "area", "input", "source"];
const CONTAINERS: &[&str] = &["ac:layout", "ac:layout-section", "ac:layout-cell"];
const INLINE_CONTAINER: &str = "ac:inline-comment-marker";
const INLINE_MACROS: &[&str] = &[
    "jira",
    "status",
    "anchor",
    "emoticon",
    "mention",
    "profile-picture",
    "lozenge",
    "highlight",
];
const INLINE_ELEMENTS: &[&str] = &[
    "ac:link",
    "ac:image",
    "ac:emoticon",
    "ac:placeholder",
    "ri:user",
    "ri:page",
    "ri:attachment",
    "at:var",
    "time",
];

pub fn to_editable(storage: &str) -> Result<Editable> {
    let doc = Doc::parse(storage).map_err(|e| Error::Other(e.to_string()))?;
    let mut ed = Editable {
        html: String::new(),
        fragments: Vec::new(),
        users: Vec::new(),
    };
    emit(&doc, 0..doc.toks.len(), &mut ed);
    Ok(ed)
}

fn emit(doc: &Doc, range: std::ops::Range<usize>, ed: &mut Editable) {
    let mut i = range.start;
    while i < range.end {
        let tok = &doc.toks[i];
        let src = &doc.src[tok.span.clone()];
        match tok.kind {
            TokKind::Text => ed.html.push_str(src),
            TokKind::Other => {
                if let Some(body) = src
                    .strip_prefix("<![CDATA[")
                    .and_then(|t| t.strip_suffix("]]>"))
                {
                    ed.html.push_str(&escape_text(body));
                }
            }
            TokKind::End => {}
            TokKind::Start | TokKind::Empty => {
                let name = tok.name.as_str();
                let self_closing = tok.kind == TokKind::Empty && !VOID_ELEMENTS.contains(&name);
                if !name.contains(':') && !self_closing {
                    ed.html.push_str(src);
                    if tok.kind == TokKind::Start {
                        emit(doc, doc.children(i), ed);
                        if let Some(close) = tok.close {
                            ed.html.push_str(&doc.src[doc.toks[close].span.clone()]);
                        }
                        i = tok.close.unwrap_or(i);
                    }
                } else if (CONTAINERS.contains(&name) || name == INLINE_CONTAINER)
                    && tok.kind == TokKind::Start
                    && tok.close.is_some()
                {
                    let close = tok.close.unwrap();
                    let open_n = push_fragment(ed, src.to_string());
                    let close_n =
                        push_fragment(ed, doc.src[doc.toks[close].span.clone()].to_string());
                    let tag = if name == INLINE_CONTAINER {
                        "span"
                    } else {
                        "div"
                    };
                    ed.html.push_str(&format!(r#"<{tag} class="sv-container" data-sv-open="{open_n}" data-sv-close="{close_n}">"#));
                    emit(doc, doc.children(i), ed);
                    ed.html.push_str(&format!("</{tag}>"));
                    i = close;
                } else {
                    let outer = doc.outer(i);
                    let n = push_fragment(ed, doc.src[outer].to_string());
                    let (inline, label) = describe(doc, i, ed);
                    let class = if inline {
                        "sv-opaque"
                    } else {
                        "sv-opaque sv-block"
                    };
                    ed.html.push_str(&format!(r#"<span class="{class}" contenteditable="false" data-sv="{n}">{label}</span>"#));
                    i = tok.close.unwrap_or(i);
                }
            }
        }
        i += 1;
    }
}

fn push_fragment(ed: &mut Editable, source: String) -> usize {
    ed.fragments.push(source);
    ed.fragments.len() - 1
}

fn escape_attr(text: &str) -> String {
    escape_text(text).replace('"', "&quot;")
}

fn param(doc: &Doc, open: usize, name: &str) -> Option<String> {
    doc.children(open).find_map(|j| {
        let t = &doc.toks[j];
        (t.kind == TokKind::Start
            && t.name == "ac:parameter"
            && attr(&doc.src[t.span.clone()], "ac:name").as_deref() == Some(name))
        .then(|| doc.text(doc.children(j)))
    })
}

fn child(doc: &Doc, open: usize, name: &str) -> Option<usize> {
    doc.children(open).find(|&j| {
        doc.toks[j].name == name && matches!(doc.toks[j].kind, TokKind::Start | TokKind::Empty)
    })
}

fn describe(doc: &Doc, i: usize, ed: &mut Editable) -> (bool, String) {
    let tok = &doc.toks[i];
    let src = &doc.src[tok.span.clone()];
    let name = tok.name.as_str();
    match name {
        "ac:structured-macro" | "ac:macro" => {
            let macro_name = attr(src, "ac:name").unwrap_or_default();
            let inline = INLINE_MACROS.contains(&macro_name.as_str());
            let label = match macro_name.as_str() {
                "jira" => match param(doc, i, "key") {
                    Some(key) => format!(
                        r#"<span class="sv-jira" data-jira-key="{}">{}</span>"#,
                        escape_attr(&key),
                        escape_text(&key)
                    ),
                    None => "Jira 问题列表".to_string(),
                },
                "status" => format!(
                    r#"<span class="sv-status">{}</span>"#,
                    escape_text(&param(doc, i, "title").unwrap_or_default())
                ),
                "anchor" => "⚓".to_string(),
                "code" | "noformat" => {
                    let body = child(doc, i, "ac:plain-text-body").map(|b| {
                        doc.children(b)
                            .filter_map(|j| {
                                doc.src[doc.toks[j].span.clone()]
                                    .strip_prefix("<![CDATA[")
                                    .and_then(|t| t.strip_suffix("]]>"))
                            })
                            .collect::<String>()
                    });
                    let title = param(doc, i, "title")
                        .map(|t| {
                            format!(r#"<span class="sv-macro-title">{}</span>"#, escape_text(&t))
                        })
                        .unwrap_or_default();
                    format!(
                        r#"{title}<span class="sv-code">{}</span>"#,
                        escape_text(&body.unwrap_or_default())
                    )
                }
                _ => {
                    let title = param(doc, i, "title");
                    let body = child(doc, i, "ac:rich-text-body")
                        .map(|b| readable_lines(&doc.src[doc.inner(b)]))
                        .unwrap_or_default();
                    let mut html = format!(
                        r#"<span class="sv-macro-title">{}{}</span>"#,
                        escape_text(&macro_label(&macro_name)),
                        title
                            .map(|t| format!("：{}", escape_text(&t)))
                            .unwrap_or_default()
                    );
                    for line in body.iter().take(12) {
                        html.push_str(&format!(
                            r#"<span class="sv-line">{}</span>"#,
                            escape_text(line)
                        ));
                    }
                    if body.len() > 12 {
                        html.push_str(r#"<span class="sv-line">…</span>"#);
                    }
                    html
                }
            };
            (inline, label)
        }
        "ac:task-list" => {
            let mut html = String::new();
            for t in crate::text::inline_tasks(&doc.src[doc.outer(i)]) {
                for key in &t.assignees {
                    if !ed.users.contains(key) {
                        ed.users.push(key.clone());
                    }
                }
                html.push_str(&format!(
                    r#"<span class="sv-line">{} {}</span>"#,
                    if t.done { "☑" } else { "☐" },
                    escape_text(&t.text)
                ));
            }
            (false, html)
        }
        "ac:image" => {
            let label = if let Some(a) = child(doc, i, "ri:attachment") {
                let file =
                    attr(&doc.src[doc.toks[a].span.clone()], "ri:filename").unwrap_or_default();
                format!(
                    r#"<img data-sv-attachment="{}" alt="{}" />"#,
                    escape_attr(&file),
                    escape_attr(&file)
                )
            } else if let Some(u) = child(doc, i, "ri:url") {
                let url = attr(&doc.src[doc.toks[u].span.clone()], "ri:value").unwrap_or_default();
                format!(r#"<img data-sv-url="{}" alt="" />"#, escape_attr(&url))
            } else {
                "[图片]".to_string()
            };
            (true, label)
        }
        "ac:link" => {
            let body = child(doc, i, "ac:plain-text-link-body")
                .or_else(|| child(doc, i, "ac:link-body"))
                .map(|b| {
                    doc.text(doc.children(b))
                        .replace("<![CDATA[", "")
                        .replace("]]>", "")
                })
                .filter(|t| !t.is_empty());
            let label = if let Some(u) = child(doc, i, "ri:user") {
                let key = attr(&doc.src[doc.toks[u].span.clone()], "ri:userkey")
                    .or_else(|| attr(&doc.src[doc.toks[u].span.clone()], "ri:username"))
                    .unwrap_or_default();
                if !ed.users.contains(&key) {
                    ed.users.push(key.clone());
                }
                format!(
                    r#"<span class="sv-user" data-sv-user="{}">@用户</span>"#,
                    escape_attr(&key)
                )
            } else {
                let target = child(doc, i, "ri:page")
                    .and_then(|p| attr(&doc.src[doc.toks[p].span.clone()], "ri:content-title"))
                    .or_else(|| {
                        child(doc, i, "ri:attachment")
                            .and_then(|p| attr(&doc.src[doc.toks[p].span.clone()], "ri:filename"))
                    })
                    .or_else(|| attr(src, "ac:anchor"))
                    .unwrap_or_else(|| "链接".into());
                format!(
                    r#"<span class="sv-link">{}</span>"#,
                    escape_text(&body.unwrap_or(target))
                )
            };
            (true, label)
        }
        "ac:emoticon" => (
            true,
            emoticon(&attr(src, "ac:name").unwrap_or_default()).to_string(),
        ),
        "time" => (
            true,
            format!(
                r#"<span class="sv-date">{}</span>"#,
                escape_text(&attr(src, "datetime").unwrap_or_default())
            ),
        ),
        "ac:placeholder" => (
            true,
            format!(
                r#"<span class="sv-placeholder">{}</span>"#,
                escape_text(&doc.text(doc.children(i)))
            ),
        ),
        _ => {
            let inline = INLINE_ELEMENTS.contains(&name);
            let text = readable_lines(&doc.src[doc.outer(i)]).join(" ");
            (
                inline,
                if text.is_empty() {
                    format!("[{}]", escape_text(name))
                } else {
                    escape_text(&text)
                },
            )
        }
    }
}

fn macro_label(name: &str) -> String {
    match name {
        "info" => "信息".into(),
        "note" => "注意".into(),
        "tip" => "提示".into(),
        "warning" => "警告".into(),
        "panel" => "面板".into(),
        "expand" => "展开块".into(),
        "toc" => "目录".into(),
        "children" => "子页面列表".into(),
        "include" | "excerpt-include" => "引用其他页面".into(),
        "excerpt" => "摘要".into(),
        "section" | "column" => "分栏".into(),
        "attachments" => "附件列表".into(),
        _ => format!("宏 {name}"),
    }
}

fn emoticon(name: &str) -> &'static str {
    match name {
        "smile" => "🙂",
        "sad" => "🙁",
        "cheeky" => "😛",
        "laugh" => "😄",
        "wink" => "😉",
        "thumbs-up" => "👍",
        "thumbs-down" => "👎",
        "information" => "ℹ️",
        "tick" => "✅",
        "cross" => "❌",
        "warning" => "⚠️",
        "plus" => "➕",
        "minus" => "➖",
        "question" => "❓",
        "light-on" | "light-off" => "💡",
        "yellow-star" | "red-star" | "green-star" | "blue-star" => "⭐",
        "heart" => "❤️",
        "broken-heart" => "💔",
        _ => "🙂",
    }
}

fn normalize_placeholder_elements(xhtml: &str) -> Result<String> {
    if !xhtml.contains("data-sv") && !xhtml.contains("sv-opaque") && !xhtml.contains("sv-container")
    {
        return Ok(xhtml.to_string());
    }
    let doc = Doc::parse(xhtml).map_err(|e| Error::Other(e.to_string()))?;
    let mut out = String::with_capacity(xhtml.len());
    emit_normalized(&doc, 0..doc.toks.len(), &mut out)?;
    Ok(out)
}

fn emit_normalized(doc: &Doc, range: std::ops::Range<usize>, out: &mut String) -> Result<()> {
    let mut i = range.start;
    while i < range.end {
        let tok = &doc.toks[i];
        let src = &doc.src[tok.span.clone()];
        match tok.kind {
            TokKind::Text | TokKind::Other => out.push_str(src),
            TokKind::End => {}
            TokKind::Start | TokKind::Empty => {
                let data_sv = attr(src, "data-sv");
                let data_open = attr(src, "data-sv-open");
                let data_close = attr(src, "data-sv-close");
                let class_val = attr(src, "class").unwrap_or_default();
                let has_sv_class = class_val
                    .split_whitespace()
                    .any(|c| c == "sv-opaque" || c == "sv-container");

                if let Some(raw_n) = data_sv {
                    let n: usize = raw_n.parse().map_err(|_| {
                        Error::Other(format!("编辑内容中的占位块编号无效：{raw_n}"))
                    })?;
                    if tok.kind == TokKind::Start {
                        let Some(close) = tok.close else {
                            return Err(Error::Other(format!(
                                "编辑内容中的占位块（{n}）未正常闭合"
                            )));
                        };
                        out.push_str(&format!("<!--seevon:{n}-->"));
                        i = close;
                    } else {
                        out.push_str(&format!("<!--seevon:{n}-->"));
                    }
                } else if data_open.is_some() || data_close.is_some() {
                    let (Some(raw_open), Some(raw_close)) = (data_open, data_close) else {
                        return Err(Error::Other("编辑内容中的布局容器占位属性不完整".into()));
                    };
                    let open_n: usize = raw_open
                        .parse()
                        .map_err(|_| Error::Other(format!("无效的容器占位块编号：{raw_open}")))?;
                    let close_n: usize = raw_close
                        .parse()
                        .map_err(|_| Error::Other(format!("无效的容器占位块编号：{raw_close}")))?;
                    let Some(close) = tok.close else {
                        return Err(Error::Other(format!(
                            "布局容器占位块（{open_n}/{close_n}）未正常闭合"
                        )));
                    };
                    out.push_str(&format!("<!--seevon:{open_n}-->"));
                    emit_normalized(doc, doc.children(i), out)?;
                    out.push_str(&format!("<!--seevon:{close_n}-->"));
                    i = close;
                } else if has_sv_class {
                    return Err(Error::Other(
                        "编辑内容中残留缺少还原编号的编辑器占位元素，已停止保存".into(),
                    ));
                } else {
                    out.push_str(src);
                    if tok.kind == TokKind::Start
                        && let Some(close) = tok.close
                    {
                        emit_normalized(doc, doc.children(i), out)?;
                        out.push_str(&doc.src[doc.toks[close].span.clone()]);
                        i = close;
                    }
                }
            }
        }
        i += 1;
    }
    Ok(())
}

pub fn from_editable(xhtml: &str, fragments: &[String]) -> Result<String> {
    from_editable_inner(xhtml, fragments, false)
}

/// 严格还原模式（供 Agent / CLI 双步无损编辑使用）：要求原页面的全部受保护片段均被完整保留。
pub fn from_editable_preserving_all(xhtml: &str, fragments: &[String]) -> Result<String> {
    from_editable_inner(xhtml, fragments, true)
}

fn from_editable_inner(xhtml: &str, fragments: &[String], require_all: bool) -> Result<String> {
    let normalized = normalize_placeholder_elements(xhtml)?;
    let mut missing = None;
    let mut used = vec![false; fragments.len()];
    let storage = MARKER
        .replace_all(&normalized, |c: &regex::Captures| {
            let n: usize = c[1].parse().unwrap_or(usize::MAX);
            match fragments.get(n) {
                Some(f) => {
                    used[n] = true;
                    f.clone()
                }
                None => {
                    missing = Some(n);
                    String::new()
                }
            }
        })
        .into_owned();
    if let Some(n) = missing {
        return Err(Error::Other(format!("编辑内容中有无法识别的占位块（{n}）")));
    }
    if require_all && let Some(idx) = used.iter().position(|&u| !u) {
        return Err(Error::Other(format!(
            "受保护的宏或容器占位片段（#{idx}）在提交内容中缺失，为防止页面内容损失已拒绝写入"
        )));
    }
    validate(&storage)?;
    Ok(storage)
}

pub fn validate(storage: &str) -> Result<()> {
    let wrapped = format!(
        r#"<seevon-root xmlns:ac="urn:ac" xmlns:ri="urn:ri" xmlns:at="urn:at">{storage}</seevon-root>"#
    );
    let mut reader = Reader::from_str(&wrapped);
    reader.config_mut().check_end_names = true;
    loop {
        match reader.read_event() {
            Ok(Event::Eof) => return Ok(()),
            Ok(Event::Start(e) | Event::Empty(e)) => {
                for a in e.attributes().flatten() {
                    let key = a.key.into_inner();
                    if matches!(
                        key,
                        "data-sv"
                            | "data-sv-open"
                            | "data-sv-close"
                            | "data-sv-attachment"
                            | "data-sv-url"
                            | "data-sv-user"
                    ) {
                        return Err(Error::Other(
                            "页面内容含有未还原的编辑器占位元素，已停止保存".into(),
                        ));
                    }
                }
            }
            Ok(_) => {}
            Err(e) => return Err(Error::Other(format!("页面内容格式不正确，未保存：{e}"))),
        }
    }
}

pub fn strip_template_variables(storage: &str) -> String {
    static DECL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)<at:declarations\s*/>|<at:declarations>.*?</at:declarations>").unwrap()
    });
    static VAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<at:var\b[^>]*/>|<at:var\b[^>]*>.*?</at:var>").unwrap());
    VAR.replace_all(&DECL.replace_all(storage, ""), "")
        .into_owned()
}

pub fn plain_to_storage(text: &str) -> String {
    text.trim()
        .split('\n')
        .map(|line| {
            if line.trim().is_empty() {
                "<p>&nbsp;</p>".to_string()
            } else {
                format!("<p>{}</p>", escape_text(line))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<ac:layout><ac:layout-section ac:type="single"><ac:layout-cell><p>文字 <strong>粗</strong> <ac:structured-macro ac:name="jira" ac:schema-version="1"><ac:parameter ac:name="key">AB-1</ac:parameter></ac:structured-macro></p><ac:structured-macro ac:name="code"><ac:plain-text-body><![CDATA[a < b]]></ac:plain-text-body></ac:structured-macro><p><ac:link><ri:user ri:userkey="k1" /></ac:link></p></ac:layout-cell></ac:layout-section></ac:layout>"#;

    #[test]
    fn opaque_and_containers() {
        let ed = to_editable(PAGE).unwrap();
        assert_eq!(ed.fragments.len(), 9);
        assert!(ed.html.contains("<strong>粗</strong>"));
        assert!(ed.html.contains(r#"data-jira-key="AB-1""#));
        assert!(ed.html.contains(r#"<span class="sv-code">a &lt; b</span>"#));
        assert!(ed.html.contains(r#"data-sv-user="k1""#));
        assert_eq!(ed.users, vec!["k1"]);
    }

    #[test]
    fn round_trip_preserves_bytes() {
        let ed = to_editable(PAGE).unwrap();
        let container =
            Regex::new(r#"<div class="sv-container" data-sv-open="(\d+)" data-sv-close="(\d+)">"#)
                .unwrap();
        let mut html = ed.html.clone();
        let mut closes = Vec::new();
        for c in container.captures_iter(&ed.html) {
            html = html.replacen(&c[0], &format!("<!--seevon:{}-->", &c[1]), 1);
            closes.push(c[2].to_string());
        }
        let opaque = Regex::new(
            r#"<(span) class="sv-opaque[^"]*" contenteditable="false" data-sv="(\d+)">"#,
        )
        .unwrap();
        while let Some(c) = opaque.captures(&html) {
            let (whole, tag, n) = (c.get(0).unwrap(), c[1].to_string(), c[2].to_string());
            let mut depth = 0;
            let mut pos = whole.end();
            let open = format!("<{tag}");
            let close = format!("</{tag}>");
            loop {
                let next_open = html[pos..].find(&open).map(|p| p + pos);
                let next_close = html[pos..].find(&close).map(|p| p + pos).unwrap();
                match next_open {
                    Some(o) if o < next_close => {
                        depth += 1;
                        pos = o + open.len();
                    }
                    _ if depth > 0 => {
                        depth -= 1;
                        pos = next_close + close.len();
                    }
                    _ => {
                        html.replace_range(
                            whole.start()..next_close + close.len(),
                            &format!("<!--seevon:{n}-->"),
                        );
                        break;
                    }
                }
            }
        }
        for n in &closes {
            let at = html.rfind("</div>").unwrap();
            html.replace_range(at..at + 6, &format!("<!--seevon:{n}-->"));
        }
        assert_eq!(from_editable(&html, &ed.fragments).unwrap(), PAGE);
    }

    #[test]
    fn rejects_broken_xml_and_unknown_marker() {
        assert!(from_editable("<p>a<b>c</p>", &[]).is_err());
        assert!(from_editable("<p>x<!--seevon:5--></p>", &[]).is_err());
        assert!(validate("<p>a&nbsp;b<br /></p>").is_ok());
    }

    #[test]
    fn self_closing_date_and_templates() {
        let ed = to_editable(r#"<p>截止 <time datetime="2026-10-30" /> 前完成<br /></p>"#).unwrap();
        assert_eq!(ed.fragments, vec![r#"<time datetime="2026-10-30" />"#]);
        let s = r#"<at:declarations><at:string at:name="x" /></at:declarations><p>日期 <at:var at:name="x" /></p>"#;
        assert_eq!(strip_template_variables(s), "<p>日期 </p>");
        assert_eq!(
            plain_to_storage("a<b\n\nc"),
            "<p>a&lt;b</p><p>&nbsp;</p><p>c</p>"
        );
    }

    #[test]
    fn direct_agent_editable_round_trip_preserves_macros_and_rejects_dropped_fragments() {
        let ed = to_editable(PAGE).unwrap();
        // 不经前端 DOM 转换、直接把 to_editable 返回的 data-sv HTML 原样提交，必须逐字节一致
        assert_eq!(
            from_editable_preserving_all(&ed.html, &ed.fragments).unwrap(),
            PAGE
        );

        // 仅修改普通段落文字，宏与布局容器保持逐字节原样
        let edited_html = ed.html.replacen(
            "文字 <strong>粗</strong>",
            "新段落 <strong>加粗</strong>",
            1,
        );
        let expected = PAGE.replacen(
            "文字 <strong>粗</strong>",
            "新段落 <strong>加粗</strong>",
            1,
        );
        assert_eq!(
            from_editable_preserving_all(&edited_html, &ed.fragments).unwrap(),
            expected
        );

        // 删掉某个受保护片段（jira 宏为 #6）时严格模式必须拒绝保存
        let jira_placeholder = r#"<span class="sv-opaque" contenteditable="false" data-sv="6"><span class="sv-jira" data-jira-key="AB-1">AB-1</span></span>"#;
        assert!(ed.html.contains(jira_placeholder));
        let dropped = ed.html.replacen(jira_placeholder, "", 1);
        assert!(from_editable_preserving_all(&dropped, &ed.fragments).is_err());

        // 破坏了 data-sv 属性但残留编辑器占位 class 时必须拒绝保存
        let corrupted = ed.html.replacen(r#"data-sv="6""#, "", 1);
        assert!(from_editable(&corrupted, &ed.fragments).is_err());
    }
}
