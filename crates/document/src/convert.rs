//! 工作空间文档与外部系统（Jira / Confluence）之间的双向格式转换：
//! - `html_to_markdown`：将 Jira / Wiki 渲染出的 HTML 清洗并转换为 GFM Markdown（供知识库剪藏与 MCP 上下文提纯）；
//! - `markdown_to_storage`：将 GFM Markdown 转换为 Confluence XHTML Storage 格式（含代码块宏与 `ws://asset/` 本地图片占位）。

use std::sync::LazyLock;

use dom_query::{Document, NodeRef};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use regex::Regex;

/// 正文中引用的本地图片前缀：`ws://asset/<id>`
pub const ASSET_PREFIX: &str = "ws://asset/";
/// 正文中链接到其他文档的前缀：`ws://doc/<id>`
pub const DOC_PREFIX: &str = "ws://doc/";

static WS_ASSET_PLACEHOLDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"<ac:image\b[^>]*>\s*<ri:attachment\b[^>]*\bri:filename="ws-asset:[^"]*"\s*(?:/>|>\s*</ri:attachment>)\s*</ac:image>"#,
    )
    .unwrap()
});

static WS_ASSET_REF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:ws-asset:|ws://asset/)([^"\s<>)\]]+)"#).unwrap());

fn resolve_relative(url: &str, base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if !base.is_empty() && url.starts_with('/') && !url.starts_with("//") {
        format!("{base}{url}")
    } else {
        url.to_string()
    }
}

fn looks_like_image_href(href: &str) -> bool {
    let path = href
        .split(['?', '#'])
        .next()
        .unwrap_or(href)
        .to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".svg"]
        .iter()
        .any(|ext| path.ends_with(ext))
}

/// 将外部系统渲染出的 HTML 转换为结构化 GFM Markdown。
pub fn html_to_markdown(html: &str, base_url: &str) -> String {
    if html.trim().is_empty() {
        return String::new();
    }
    let doc = Document::fragment(html);
    doc.select("script, style, .aui-icon, a[name]:not([href])")
        .remove();

    let root = doc.root();
    let mut out = String::new();
    for child in root.children() {
        render_md_node(&child, base_url, &mut out, &MdCtx::default());
    }
    normalize_markdown(&out)
}

#[derive(Clone, Default)]
struct MdCtx {
    list_depth: usize,
    ordered_index: Option<usize>,
    in_table_cell: bool,
    in_inline_code: bool,
}

fn render_md_node(node: &NodeRef<'_>, base_url: &str, out: &mut String, ctx: &MdCtx) {
    if node.is_text() {
        let raw = node.text();
        if ctx.in_inline_code {
            out.push_str(&raw);
            return;
        }
        let cleaned = collapse_inline_ws(&raw);
        if !cleaned.is_empty() {
            out.push_str(&cleaned);
        }
        return;
    }
    if !node.is_element() {
        for c in node.children() {
            render_md_node(&c, base_url, out, ctx);
        }
        return;
    }

    let tag = node
        .node_name()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match tag.as_str() {
        "script" | "style" => {}
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = tag[1..].parse::<usize>().unwrap_or(1);
            ensure_blank_line(out);
            out.push_str(&"#".repeat(level));
            out.push(' ');
            let inner = collect_children_md(node, base_url, ctx);
            out.push_str(inner.trim());
            out.push_str("\n\n");
        }
        "p" | "div" | "section" | "article" => {
            if ctx.in_table_cell {
                let inner = collect_children_md(node, base_url, ctx);
                if !inner.trim().is_empty() {
                    if !out.ends_with(' ') && !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(inner.trim());
                }
            } else {
                let inner = collect_children_md(node, base_url, ctx);
                if !inner.trim().is_empty() {
                    ensure_blank_line(out);
                    out.push_str(inner.trim());
                    out.push_str("\n\n");
                }
            }
        }
        "br" => {
            if ctx.in_table_cell {
                out.push(' ');
            } else {
                out.push_str("  \n");
            }
        }
        "hr" => {
            ensure_blank_line(out);
            out.push_str("---\n\n");
        }
        "pre" => {
            let lang = extract_code_lang(node);
            let raw_text = node.text().to_string();
            let code_body = raw_text.trim_end_matches('\n');
            if ctx.in_table_cell {
                out.push('`');
                out.push_str(&code_body.replace('\n', " "));
                out.push('`');
            } else {
                ensure_blank_line(out);
                out.push_str("```");
                out.push_str(&lang);
                out.push('\n');
                out.push_str(code_body);
                out.push_str("\n```\n\n");
            }
        }
        "code" => {
            let text = node.text().to_string();
            if !text.is_empty() {
                out.push('`');
                out.push_str(text.trim());
                out.push('`');
            }
        }
        "strong" | "b" => {
            let inner = collect_children_md(node, base_url, ctx);
            if !inner.trim().is_empty() {
                out.push_str("**");
                out.push_str(inner.trim());
                out.push_str("**");
            }
        }
        "em" | "i" => {
            let inner = collect_children_md(node, base_url, ctx);
            if !inner.trim().is_empty() {
                out.push('*');
                out.push_str(inner.trim());
                out.push('*');
            }
        }
        "del" | "s" | "strike" => {
            let inner = collect_children_md(node, base_url, ctx);
            if !inner.trim().is_empty() {
                out.push_str("~~");
                out.push_str(inner.trim());
                out.push_str("~~");
            }
        }
        "blockquote" => {
            let inner = collect_children_md(node, base_url, ctx);
            let trimmed = inner.trim();
            if !trimmed.is_empty() {
                ensure_blank_line(out);
                for line in trimmed.lines() {
                    if line.trim().is_empty() {
                        out.push_str(">\n");
                    } else {
                        out.push_str("> ");
                        out.push_str(line);
                        out.push('\n');
                    }
                }
                out.push('\n');
            }
        }
        "ul" => {
            if ctx.list_depth == 0 && !ctx.in_table_cell {
                ensure_blank_line(out);
            } else if !out.ends_with('\n') {
                out.push('\n');
            }
            for child in node.children() {
                if child
                    .node_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("li"))
                {
                    let mut child_ctx = ctx.clone();
                    child_ctx.list_depth = ctx.list_depth + 1;
                    child_ctx.ordered_index = None;
                    render_list_item(&child, base_url, out, &child_ctx);
                }
            }
            if ctx.list_depth == 0 && !ctx.in_table_cell {
                out.push('\n');
            }
        }
        "ol" => {
            if ctx.list_depth == 0 && !ctx.in_table_cell {
                ensure_blank_line(out);
            } else if !out.ends_with('\n') {
                out.push('\n');
            }
            let mut idx = 1usize;
            for child in node.children() {
                if child
                    .node_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("li"))
                {
                    let mut child_ctx = ctx.clone();
                    child_ctx.list_depth = ctx.list_depth + 1;
                    child_ctx.ordered_index = Some(idx);
                    render_list_item(&child, base_url, out, &child_ctx);
                    idx += 1;
                }
            }
            if ctx.list_depth == 0 && !ctx.in_table_cell {
                out.push('\n');
            }
        }
        "input" => {
            if node
                .attr("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
            {
                let checked = node.has_attr("checked");
                out.push_str(if checked { "[x] " } else { "[ ] " });
            }
        }
        "a" => {
            let href = node.attr("href").map(|s| s.to_string()).unwrap_or_default();
            // 若 a 下仅包裹了一张图片（例如 Jira 缩略图套原图链接），直接渲染原图避免“图片套链接”
            let elem_children: Vec<_> = node
                .children()
                .into_iter()
                .filter(|c| c.is_element())
                .collect();
            if elem_children.len() == 1
                && elem_children[0]
                    .node_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("img"))
            {
                render_img(&elem_children[0], Some(&href), base_url, out);
                return;
            }
            let inner = collect_children_md(node, base_url, ctx);
            let label = inner.trim();
            if href.is_empty() {
                out.push_str(label);
            } else {
                let full = resolve_relative(&href, base_url);
                let display = if label.is_empty() {
                    full.as_str()
                } else {
                    label
                };
                out.push('[');
                out.push_str(display);
                out.push_str("](");
                out.push_str(&full);
                out.push(')');
            }
        }
        "img" => {
            render_img(node, None, base_url, out);
        }
        "table" => {
            render_table(node, base_url, out);
        }
        _ => {
            for c in node.children() {
                render_md_node(&c, base_url, out, ctx);
            }
        }
    }
}

fn render_img(img: &NodeRef<'_>, outer_href: Option<&str>, base_url: &str, out: &mut String) {
    let data_src = img.attr("data-image-src").map(|s| s.to_string());
    let href_img = outer_href
        .filter(|h| looks_like_image_href(h))
        .map(str::to_string);
    let raw_src = data_src
        .or(href_img)
        .or_else(|| img.attr("src").map(|s| s.to_string()))
        .unwrap_or_default();
    if raw_src.is_empty() {
        return;
    }
    let src = resolve_relative(&raw_src, base_url);
    let alt = img
        .attr("alt")
        .or_else(|| img.attr("file-preview-title"))
        .map(|s| s.to_string())
        .unwrap_or_default();
    out.push_str("![");
    out.push_str(&alt);
    out.push_str("](");
    out.push_str(&src);
    out.push(')');
}

fn render_list_item(li: &NodeRef<'_>, base_url: &str, out: &mut String, ctx: &MdCtx) {
    let indent = "  ".repeat(ctx.list_depth.saturating_sub(1));
    let marker = match ctx.ordered_index {
        Some(i) => format!("{i}. "),
        None => "- ".to_string(),
    };
    let mut inline_part = String::new();
    let mut nested_part = String::new();
    for c in li.children() {
        if c.node_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("ul") || n.eq_ignore_ascii_case("ol"))
        {
            render_md_node(&c, base_url, &mut nested_part, ctx);
        } else {
            render_md_node(&c, base_url, &mut inline_part, ctx);
        }
    }
    out.push_str(&indent);
    out.push_str(&marker);
    out.push_str(inline_part.trim().replace("\n\n", " ").as_str());
    out.push('\n');
    if !nested_part.trim().is_empty() {
        for line in nested_part.lines() {
            if !line.trim().is_empty() {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
}

fn render_table(table: &NodeRef<'_>, base_url: &str, out: &mut String) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    collect_table_rows(table, base_url, &mut rows);
    if rows.is_empty() {
        return;
    }
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return;
    }
    ensure_blank_line(out);
    for (idx, mut row) in rows.into_iter().enumerate() {
        row.resize(cols, String::new());
        let escaped: Vec<String> = row
            .into_iter()
            .map(|cell| {
                cell.replace('|', "\\|")
                    .replace('\n', " ")
                    .trim()
                    .to_string()
            })
            .collect();
        out.push_str("| ");
        out.push_str(&escaped.join(" | "));
        out.push_str(" |\n");
        if idx == 0 {
            out.push_str("| ");
            out.push_str(&vec!["---"; cols].join(" | "));
            out.push_str(" |\n");
        }
    }
    out.push('\n');
}

fn collect_table_rows(node: &NodeRef<'_>, base_url: &str, rows: &mut Vec<Vec<String>>) {
    for child in node.children() {
        let Some(name) = child.node_name().map(|n| n.to_ascii_lowercase()) else {
            continue;
        };
        match name.as_str() {
            "thead" | "tbody" | "tfoot" => collect_table_rows(&child, base_url, rows),
            "tr" => {
                let mut cells = Vec::new();
                let cell_ctx = MdCtx {
                    in_table_cell: true,
                    ..Default::default()
                };
                for td in child.children() {
                    if td.node_name().is_some_and(|n| {
                        n.eq_ignore_ascii_case("th") || n.eq_ignore_ascii_case("td")
                    }) {
                        cells.push(
                            collect_children_md(&td, base_url, &cell_ctx)
                                .trim()
                                .to_string(),
                        );
                    }
                }
                if !cells.is_empty() {
                    rows.push(cells);
                }
            }
            _ => {}
        }
    }
}

fn extract_code_lang(pre: &NodeRef<'_>) -> String {
    if let Some(classes) = pre.attr("class") {
        for cls in classes.split_whitespace() {
            if let Some(lang) = cls.strip_prefix("code-") {
                return lang.to_string();
            }
            if let Some(lang) = cls.strip_prefix("language-") {
                return lang.to_string();
            }
        }
    }
    for child in pre.children() {
        if child
            .node_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("code"))
            && let Some(classes) = child.attr("class")
        {
            for cls in classes.split_whitespace() {
                if let Some(lang) = cls.strip_prefix("language-") {
                    return lang.to_string();
                }
                if let Some(lang) = cls.strip_prefix("code-") {
                    return lang.to_string();
                }
            }
        }
    }
    String::new()
}

fn collect_children_md(node: &NodeRef<'_>, base_url: &str, ctx: &MdCtx) -> String {
    let mut buf = String::new();
    for c in node.children() {
        render_md_node(&c, base_url, &mut buf, ctx);
    }
    buf
}

fn collapse_inline_ws(text: &str) -> String {
    let replaced = text.replace('\u{00a0}', " ");
    let mut out = String::with_capacity(replaced.len());
    let mut prev_ws = false;
    for ch in replaced.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn ensure_blank_line(out: &mut String) {
    if out.is_empty() {
        return;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    if out.ends_with("\n\n") {
        return;
    }
    if out.ends_with('\n') {
        out.push('\n');
    } else {
        out.push_str("\n\n");
    }
}

fn normalize_markdown(s: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut blank_run = 0usize;
    for line in s.lines() {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !lines.is_empty() {
                lines.push("");
            }
        } else {
            blank_run = 0;
            lines.push(line.trim_end());
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 将 GFM Markdown 转换为 Confluence XHTML Storage 格式。
///
/// 本地图片 `ws://asset/<id>` 会转换为附件引用 `<ri:attachment ri:filename="ws-asset:<id>" />`，
/// 并返回按出现顺序去重后的资源 ID 列表 `(storage_xhtml, asset_ids)`。
pub fn markdown_to_storage(markdown: &str) -> (String, Vec<String>) {
    markdown_to_storage_with_breaks(markdown, false)
}

/// 将评论中的 GFM Markdown 转换为 Confluence XHTML Storage 格式：
/// - 保留单换行（`SoftBreak` → `<br />`），符合评论框的输入直觉；
/// - 自动清理未上传的本地图片占位符；
/// - 若转换结果为空或未能通过 XML 校验，安全回退为纯文本段落。
pub fn markdown_comment_to_storage(markdown: &str) -> String {
    if markdown.trim().is_empty() {
        return String::new();
    }
    let (storage, _) = markdown_to_storage_with_breaks(markdown, true);
    let (cleaned, _) = strip_ws_asset_placeholders(&storage);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || crate::edit::validate(trimmed).is_err() {
        return crate::edit::plain_to_storage(markdown);
    }
    trimmed.to_string()
}

fn markdown_to_storage_with_breaks(markdown: &str, soft_break_as_br: bool) -> (String, Vec<String>) {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(markdown, options);

    let mut out = String::new();
    let mut assets: Vec<String> = Vec::new();
    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut code_buf = String::new();
    let mut in_table_head = false;
    let mut link_stack: Vec<Option<String>> = Vec::new();
    let mut img_state: Option<(String, String)> = None;

    for event in parser {
        if let Some((ref src, ref mut alt)) = img_state {
            match event {
                Event::Text(t) | Event::Code(t) => alt.push_str(&t),
                Event::End(TagEnd::Image) => {
                    let src = src.clone();
                    img_state = None;
                    if let Some(id) = src.strip_prefix(ASSET_PREFIX) {
                        let id = id.to_string();
                        if !assets.contains(&id) {
                            assets.push(id.clone());
                        }
                        out.push_str(&format!(
                            r#"<ac:image><ri:attachment ri:filename="ws-asset:{}" /></ac:image>"#,
                            escape_xml(&id)
                        ));
                    } else {
                        out.push_str(&format!(
                            r#"<ac:image><ri:url ri:value="{}" /></ac:image>"#,
                            escape_xml(&src)
                        ));
                    }
                }
                _ => {}
            }
            continue;
        }

        if in_code_block {
            match event {
                Event::Text(t) => code_buf.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    in_code_block = false;
                    let lang_param = if code_lang.is_empty() {
                        String::new()
                    } else {
                        format!(
                            r#"<ac:parameter ac:name="language">{}</ac:parameter>"#,
                            escape_xml(&code_lang)
                        )
                    };
                    let raw = code_buf
                        .trim_end_matches('\n')
                        .replace("]]>", "]]]]><![CDATA[>");
                    out.push_str(&format!(
                        r#"<ac:structured-macro ac:name="code">{lang_param}<ac:plain-text-body><![CDATA[{raw}]]></ac:plain-text-body></ac:structured-macro>"#
                    ));
                    code_buf.clear();
                    code_lang.clear();
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => out.push_str("<p>"),
                Tag::Heading { level, .. } => out.push_str(&format!("<{}>", heading_tag(level))),
                Tag::BlockQuote(_) => out.push_str("<blockquote>"),
                Tag::CodeBlock(kind) => {
                    in_code_block = true;
                    code_lang = match kind {
                        CodeBlockKind::Fenced(lang) => lang
                            .split_whitespace()
                            .next()
                            .unwrap_or_default()
                            .to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code_buf.clear();
                }
                Tag::List(Some(_)) => out.push_str("<ol>"),
                Tag::List(None) => out.push_str("<ul>"),
                Tag::Item => out.push_str("<li>"),
                Tag::Table(_) => out.push_str("<table>"),
                Tag::TableHead => {
                    in_table_head = true;
                    out.push_str("<thead><tr>");
                }
                Tag::TableRow => out.push_str("<tr>"),
                Tag::TableCell => out.push_str(if in_table_head { "<th>" } else { "<td>" }),
                Tag::Emphasis => out.push_str("<em>"),
                Tag::Strong => out.push_str("<strong>"),
                Tag::Strikethrough => out.push_str("<del>"),
                Tag::Link { dest_url, .. } => {
                    let href = dest_url.trim();
                    if href.is_empty() || href.starts_with("ws://") {
                        link_stack.push(None);
                    } else {
                        out.push_str(&format!(r#"<a href="{}">"#, escape_xml(href)));
                        link_stack.push(Some(href.to_string()));
                    }
                }
                Tag::Image { dest_url, .. } => {
                    img_state = Some((dest_url.to_string(), String::new()));
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => out.push_str("</p>"),
                TagEnd::Heading(level) => out.push_str(&format!("</{}>", heading_tag(level))),
                TagEnd::BlockQuote(_) => out.push_str("</blockquote>"),
                TagEnd::List(true) => out.push_str("</ol>"),
                TagEnd::List(false) => out.push_str("</ul>"),
                TagEnd::Item => out.push_str("</li>"),
                TagEnd::Table => {
                    if out.contains("<tbody>") && !out.ends_with("</tbody>") {
                        out.push_str("</tbody>");
                    }
                    out.push_str("</table>");
                }
                TagEnd::TableHead => {
                    in_table_head = false;
                    out.push_str("</tr></thead><tbody>");
                }
                TagEnd::TableRow => out.push_str("</tr>"),
                TagEnd::TableCell => out.push_str(if in_table_head { "</th>" } else { "</td>" }),
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                TagEnd::Link if link_stack.pop().flatten().is_some() => {
                    out.push_str("</a>");
                }
                _ => {}
            },
            Event::Text(t) => out.push_str(&escape_xml(&t)),
            Event::Code(c) => {
                out.push_str("<code>");
                out.push_str(&escape_xml(&c));
                out.push_str("</code>");
            }
            Event::SoftBreak => out.push_str(if soft_break_as_br { "<br />" } else { "\n" }),
            Event::HardBreak => out.push_str("<br />"),
            Event::Rule => out.push_str("<hr />"),
            Event::TaskListMarker(checked) => out.push_str(if checked { "☑ " } else { "☐ " }),
            Event::Html(raw) | Event::InlineHtml(raw) => out.push_str(&escape_xml(&raw)),
            _ => {}
        }
    }

    // 清理空表体 `<tbody></tbody>`
    let out = out.replace("<tbody></table>", "</table>");
    (out, assets)
}

/// 清理 Confluence Storage 中尚未上传替换的 `<ac:image><ri:attachment ri:filename="ws-asset:..." /></ac:image>`
/// 本地占位标签，并返回 `(清理后的 Storage, 移除数量)`。
pub fn strip_ws_asset_placeholders(storage: &str) -> (String, usize) {
    let mut removed = 0usize;
    let cleaned = WS_ASSET_PLACEHOLDER_RE.replace_all(storage, |_: &regex::Captures<'_>| {
        removed += 1;
        ""
    });
    (cleaned.into_owned(), removed)
}

/// 提取 Confluence Storage（`ws-asset:<id>`）或 Markdown（`ws://asset/<id>`）中引用的本地资源 ID 列表（按出现顺序去重）。
pub fn extract_ws_asset_ids(storage: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for caps in WS_ASSET_REF_RE.captures_iter(storage) {
        let id = caps[1].to_string();
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

fn heading_tag(level: HeadingLevel) -> &'static str {
    match level {
        HeadingLevel::H1 => "h1",
        HeadingLevel::H2 => "h2",
        HeadingLevel::H3 => "h3",
        HeadingLevel::H4 => "h4",
        HeadingLevel::H5 => "h5",
        HeadingLevel::H6 => "h6",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_jira_and_wiki_html_to_clean_markdown() {
        let html = r#"
            <h2>问题背景</h2>
            <p>接口见 <a href="/browse/ABC-12">ABC-12</a>，包含 <strong>加粗</strong> 与 <code>limit</code>。</p>
            <p><a href="/secure/attachment/99/full.png"><img src="/secure/thumbnail/99/thumb.png" alt="截图" /></a></p>
            <div class="code panel"><pre class="code-rust">fn check() -&gt; bool {
    true
}
</pre></div>
            <table><thead><tr><th>模块</th><th>状态</th></tr></thead><tbody><tr><td>鉴权</td><td>已完成</td></tr></tbody></table>
        "#;
        let md = html_to_markdown(html, "https://jira.example.com");
        assert!(md.contains("## 问题背景"));
        assert!(md.contains("[ABC-12](https://jira.example.com/browse/ABC-12)"));
        assert!(md.contains("![截图](https://jira.example.com/secure/attachment/99/full.png)"));
        assert!(!md.contains("thumb.png"));
        assert!(md.contains("```rust\nfn check() -> bool {\n    true\n}\n```"));
        assert!(md.contains("| 模块 | 状态 |"));
        assert!(md.contains("| 鉴权 | 已完成 |"));
    }

    #[test]
    fn converts_markdown_to_confluence_storage_with_assets() {
        let md = "# 设计说明\n\n见[内部笔记](ws://doc/n-1)与[外链](https://example.com)。\n\n- [x] 已完成\n- [ ] 待验证\n\n![架构图](ws://asset/img-42)\n\n```sql\nSELECT * FROM users WHERE a > 1;\n```";
        let (storage, assets) = markdown_to_storage(md);
        assert_eq!(assets, vec!["img-42"]);
        assert!(storage.contains("<h1>设计说明</h1>"));
        assert!(storage.contains("见内部笔记与<a href=\"https://example.com\">外链</a>"));
        assert!(!storage.contains("ws://doc/n-1"));
        assert!(storage.contains("☑ 已完成"));
        assert!(storage.contains("☐ 待验证"));
        assert!(
            storage.contains(
                r#"<ac:image><ri:attachment ri:filename="ws-asset:img-42" /></ac:image>"#
            )
        );
        assert!(storage.contains(r#"<ac:structured-macro ac:name="code"><ac:parameter ac:name="language">sql</ac:parameter><ac:plain-text-body><![CDATA[SELECT * FROM users WHERE a > 1;]]></ac:plain-text-body></ac:structured-macro>"#));
    }

    #[test]
    fn extracts_and_strips_ws_asset_placeholders() {
        let md = "![一](ws://asset/a-1)\n\n![二](ws://asset/b-2)\n\n![重复](ws://asset/a-1)\n\n![外链](https://example.com/c.png)";
        assert_eq!(extract_ws_asset_ids(md), vec!["a-1", "b-2"]);

        let (storage, assets) = markdown_to_storage(md);
        assert_eq!(assets, vec!["a-1", "b-2"]);
        assert_eq!(extract_ws_asset_ids(&storage), vec!["a-1", "b-2"]);

        let (stripped, count) = strip_ws_asset_placeholders(&storage);
        assert_eq!(count, 3);
        assert!(!stripped.contains("ws-asset:"));
        assert!(
            stripped.contains(
                r#"<ac:image><ri:url ri:value="https://example.com/c.png" /></ac:image>"#
            )
        );
        assert!(extract_ws_asset_ids(&stripped).is_empty());
    }

    #[test]
    fn converts_markdown_comments_preserving_soft_breaks_and_stripping_ws_assets() {
        let md = "第一行 **加粗** 和 `code`\n第二行\n\n- 要点一\n- 要点二\n\n![临时图](ws://asset/tmp-1)";
        let storage = markdown_comment_to_storage(md);
        assert!(
            storage.contains("<p>第一行 <strong>加粗</strong> 和 <code>code</code><br />第二行</p>"),
            "{storage}"
        );
        assert!(storage.contains("<ul><li>要点一</li><li>要点二</li></ul>"), "{storage}");
        assert!(!storage.contains("ws-asset:"), "{storage}");
        assert!(crate::edit::validate(&storage).is_ok());
    }
}
