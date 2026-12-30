//! Builds the result list for a query. Pure logic, no UI.

use crate::calc;
use crate::platform::everything::{Hit, Sort};
use crate::plugins::{Catalog, Command, OnEmpty, Plugin};
use crate::search::Index;
use crate::store::Store;
use crate::theme::glyph;

/// What happens when a result is chosen.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Open an app, file, folder or `shell:` target; counts towards usage.
    Launch(String),
    Find,
    UseResult(String),
    OpenUrl(String),
    Translate(String),
    Settings,
    CheckUpdate,
    Plugins,
    CompletePlugin(String),
    PreviewClipboard(String),
    CopyImage,
    CopyPaths,
    CopyNames,
    RunPlugin {
        id: String,
        keyword: String,
        input: String,
    },
    Reindex,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    App,
    File,
    Folder,
    Calc,
    Web,
    Translate,
    Plugin,
    Command,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::App => "应用",
            Kind::File => "文件",
            Kind::Folder => "文件夹",
            Kind::Calc => "计算",
            Kind::Web => "网页",
            Kind::Translate => "翻译",
            Kind::Plugin => "插件",
            Kind::Command => "命令",
        }
    }

    pub fn glyph(self) -> char {
        match self {
            Kind::App => glyph::APP,
            Kind::File => glyph::FILE,
            Kind::Folder => glyph::FOLDER,
            Kind::Calc => glyph::CALC,
            Kind::Web => glyph::GLOBE,
            Kind::Translate => glyph::TRANSLATE,
            Kind::Plugin => glyph::PLUGIN,
            Kind::Command => glyph::SETTINGS,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub kind: Kind,
    pub title: String,
    pub subtitle: String,
    pub action: Action,
    /// Path used to look up a shell icon, if any.
    pub icon_path: Option<String>,
    /// Override for the kind's default glyph.
    pub glyph: Option<char>,
}

impl Item {
    pub(super) fn new(
        kind: Kind,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        action: Action,
    ) -> Self {
        Item {
            kind,
            title: title.into(),
            subtitle: subtitle.into(),
            action,
            icon_path: None,
            glyph: None,
        }
    }
}

const MAX_APPS: usize = 6;

pub fn attachment_items(content: &crate::platform::selection::Content, filter: &str) -> Vec<Item> {
    use crate::platform::selection::{Content, GifSource};
    let filter = filter.trim().to_lowercase();
    let mut items = Vec::new();
    let mut add = |title: &str, keyword: &str, subtitle: &str, action| {
        if title.to_lowercase().contains(&filter) || keyword.contains(&filter) {
            let mut item = Item::new(Kind::Command, title, subtitle, action);
            item.glyph = Some(glyph::COPY);
            items.push(item);
        }
    };
    match content {
        Content::Image(_) => add(
            "复制图片",
            "copy image",
            "按原始尺寸复制到剪贴板",
            Action::CopyImage,
        ),
        Content::VisibleImage(_) => add(
            "复制图片",
            "copy image",
            "按屏幕显示尺寸复制。需要原图时，请在原应用中复制图片",
            Action::CopyImage,
        ),
        Content::Gif(gif) => add(
            "复制 GIF 动图",
            "copy gif image 图片",
            if matches!(gif.source, GifSource::Display) {
                "按屏幕显示尺寸复制截取的动画片段"
            } else {
                "复制完整 GIF 文件，保留原始尺寸和帧间隔"
            },
            Action::CopyImage,
        ),
        Content::Files(_) => {}
    }
    if content.paths().is_some() {
        add(
            "复制路径",
            "copy path",
            "复制完整路径，多项按行分隔",
            Action::CopyPaths,
        );
        add(
            "复制文件名",
            "copy name",
            "保留扩展名，多项按行分隔",
            Action::CopyNames,
        );
    }
    items
}

/// Only explicit commands and arithmetic override ordinary application search.
/// File search is a separate view: its query never goes through this parser.
pub enum Mode<'a> {
    Apps(&'a str),
    Calc(&'a str),
    Web(&'static str, &'a str),
    Translate(&'a str),
    Plugin(&'a str),
}

pub fn parse_mode(query: &str) -> Mode<'_> {
    let t = query.trim_start();
    if let Some(command) = t.strip_prefix('/') {
        return Mode::Plugin(command);
    }
    for prefix in ["fy ", "tr ", "翻译 "] {
        if let Some(text) = t.strip_prefix(prefix) {
            return Mode::Translate(text.trim());
        }
    }
    for (prefix, engine) in [("bd ", "百度"), ("gg ", "Google")] {
        if let Some(text) = t.strip_prefix(prefix) {
            return Mode::Web(engine, text.trim());
        }
    }
    let t = t.trim_end();
    let expression = t
        .strip_prefix('=')
        .unwrap_or(t)
        .trim_end_matches('=')
        .trim();
    if t.starts_with('=') || calc::looks_like_expression(expression) {
        return Mode::Calc(expression);
    }
    Mode::Apps(t)
}

pub fn build(query: &str, index: Option<&Index>, store: &Store, plugins: &Catalog) -> Vec<Item> {
    let q = match parse_mode(query) {
        Mode::Apps("") | Mode::Translate("") | Mode::Web(_, "") => return vec![],
        Mode::Apps(q) => q,
        Mode::Plugin(command) => return plugin_items(command, plugins, store),
        Mode::Calc(expression) => {
            let Some(value) = calc::eval(expression) else {
                return vec![];
            };
            let answer = calc::format(value);
            return vec![Item::new(
                Kind::Calc,
                answer.clone(),
                "",
                Action::UseResult(answer),
            )];
        }
        Mode::Translate(t) => {
            return vec![Item::new(
                Kind::Translate,
                format!("翻译 “{t}”"),
                "在线翻译 · 回车发送原文",
                Action::Translate(t.into()),
            )];
        }
        Mode::Web(engine, t) => {
            let prefix = if engine == "百度" {
                "https://www.baidu.com/s?wd="
            } else {
                "https://www.google.com/search?q="
            };
            return vec![Item::new(
                Kind::Web,
                format!("{engine} 搜索 “{t}”"),
                "在浏览器中打开",
                Action::OpenUrl(format!("{prefix}{}", url_encode(t))),
            )];
        }
    };

    let command = match q.to_ascii_lowercase().as_str() {
        "settings" | "设置" => Some((
            "设置",
            "快捷键、中键长按、开机启动、本地应用和插件管理",
            Action::Settings,
            glyph::SETTINGS,
        )),
        "plugins" | "插件" | "插件管理" => Some((
            "插件管理",
            "添加、启用和重新加载本地插件",
            Action::Plugins,
            glyph::PLUGIN,
        )),
        "检查更新" | "checkupdate" => Some((
            "检查更新",
            concat!(
                "当前版本 v",
                env!("CARGO_PKG_VERSION"),
                " · 从 GitHub 检查正式版"
            ),
            Action::CheckUpdate,
            glyph::REFRESH,
        )),
        "find" => Some((
            "搜索文件和文件夹",
            "Everything",
            Action::Find,
            glyph::FOLDER,
        )),
        "reindex" | "重建索引" => Some((
            "重建应用索引",
            "重新扫描开始菜单、桌面和本地应用目录",
            Action::Reindex,
            glyph::REFRESH,
        )),
        "quit" | "exit" | "退出" => Some(("退出 rtools", "关闭程序", Action::Quit, glyph::POWER)),
        _ => None,
    };
    if let Some((title, subtitle, action, glyph)) = command {
        let mut item = Item::new(Kind::Command, title, subtitle, action);
        item.glyph = Some(glyph);
        return vec![item];
    }

    if let Some(path) = crate::search::local_path(q) {
        if crate::search::executable(path)
            && path.is_file()
            && let Some(entry) = crate::search::Entry::local(path)
        {
            return vec![app_item(&entry)];
        }
        return vec![];
    }
    let Some(index) = index else { return vec![] };
    index
        .search(q, MAX_APPS, &store.usage)
        .into_iter()
        .map(app_item)
        .collect()
}

pub fn selection_items(text: &str, filter: &str, catalog: &Catalog, store: &Store) -> Vec<Item> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    // Match action metadata only. Neither field goes through the home command parser.
    let filter = filter.trim();
    // A preview opened from /foo must never default to /foobar or a title match.
    if let Some(key) = filter.strip_prefix('/')
        && let Some((plugin, cmd)) = catalog
            .commands(&store.enabled_plugins)
            .find(|(_, cmd)| cmd.keyword.eq_ignore_ascii_case(key))
    {
        return vec![plugin_action(plugin, cmd, text)];
    }
    let filter = filter.to_lowercase();
    let matches = |s: &str| filter.is_empty() || s.to_lowercase().contains(&filter);
    let mut items = Vec::new();
    if matches("中英翻译") || matches("translate") || matches("fy") {
        items.push(Item::new(
            Kind::Translate,
            "中英翻译",
            "在线翻译 · 确认后发送原文",
            Action::Translate(text.into()),
        ));
    }
    if matches("搜索本地文件") || matches("搜索文件") || matches("find") || matches("Everything")
    {
        let mut find = Item::new(
            Kind::Command,
            "搜索本地文件",
            "Everything · 查找文件和文件夹",
            Action::Find,
        );
        find.glyph = Some(glyph::FOLDER);
        items.push(find);
    }
    for (plugin, cmd) in catalog.commands(&store.enabled_plugins) {
        if matches(&cmd.title)
            || matches(&plugin.meta.name)
            || matches(&format!("/{}", cmd.keyword))
        {
            items.push(plugin_action(plugin, cmd, text));
        }
    }
    items
}

fn plugin_manager() -> Item {
    Item::new(
        Kind::Command,
        "插件管理",
        "还没有启用的命令，可添加示例插件试用",
        Action::Plugins,
    )
}

fn plugin_action(plugin: &Plugin, cmd: &Command, input: &str) -> Item {
    Item::new(
        Kind::Plugin,
        format!("/{}   {}", cmd.keyword, cmd.title),
        &plugin.meta.name,
        Action::RunPlugin {
            id: plugin.meta.id.clone(),
            keyword: cmd.keyword.clone(),
            input: input.into(),
        },
    )
}

fn plugin_items(command: &str, catalog: &Catalog, store: &Store) -> Vec<Item> {
    // Split exactly once: preserve quotes, repeated spaces and punctuation as data.
    let (prefix, input) = command
        .split_once(char::is_whitespace)
        .map_or((command, None), |(key, text)| (key, Some(text)));
    let prefix = prefix.to_ascii_lowercase();
    let mut matches = Vec::new();
    for (plugin, cmd) in catalog.commands(&store.enabled_plugins) {
        let keyword = &cmd.keyword;
        if !keyword.starts_with(&prefix) || (input.is_some() && keyword != &prefix) {
            continue;
        }
        if keyword == &prefix {
            let input = input.unwrap_or_default();
            if input.is_empty() && cmd.on_empty == OnEmpty::PreviewClipboard {
                return vec![Item::new(
                    Kind::Plugin,
                    format!("/{keyword}   {}", cmd.title),
                    format!("{} · 预览剪贴板，确认后运行", plugin.meta.name),
                    Action::PreviewClipboard(format!("/{keyword}")),
                )];
            }
            return vec![plugin_action(plugin, cmd, input)];
        }
        matches.push(Item::new(
            Kind::Plugin,
            format!("/{keyword}   {}", cmd.title),
            &plugin.meta.name,
            Action::CompletePlugin(format!("/{keyword} ")),
        ));
    }
    if command.is_empty() && matches.is_empty() {
        matches.push(plugin_manager());
    }
    matches
}

fn app_item(e: &crate::search::Entry) -> Item {
    let sub = if e.is_store_app() {
        "Microsoft Store".to_owned()
    } else {
        let directory = std::path::Path::new(&e.target)
            .parent()
            .unwrap_or_else(|| std::path::Path::new(""))
            .to_string_lossy();
        if let Some((_, folder)) = directory.split_once(r"Start Menu\Programs") {
            let folder = folder.trim_start_matches(std::path::MAIN_SEPARATOR);
            if folder.is_empty() {
                "开始菜单".to_owned()
            } else {
                format!("开始菜单  /  {folder}")
            }
        } else {
            directory.into_owned()
        }
    };
    let path = std::path::Path::new(&e.target);
    let title = if crate::search::executable(path) {
        path.file_name().and_then(|s| s.to_str()).unwrap_or(&e.name)
    } else {
        &e.name
    };
    let mut it = Item::new(Kind::App, title, sub, Action::Launch(e.target.clone()));
    it.icon_path = Some(e.target.clone());
    it
}

pub fn file_items(files: &[Hit], sort: Sort) -> Vec<Item> {
    files
        .iter()
        .map(|h| {
            let kind = if h.is_folder {
                Kind::Folder
            } else {
                Kind::File
            };
            let full = h.full_path();
            let mut it = Item::new(
                kind,
                h.name.clone(),
                crate::files::subtitle(h, sort),
                Action::Launch(full.clone()),
            );
            it.icon_path = Some(full);
            it
        })
        .collect()
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(query: &str) -> Vec<Item> {
        build(query, None, &Store::default(), &Catalog::default())
    }

    #[test]
    fn absolute_local_executable_paths_do_not_require_an_index_or_parse_arguments() {
        let dir = std::env::temp_dir().join(format!("rtools-path-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        for suffix in [".exe", ".BAT", ".cmd", ".bat.txt"] {
            let path = dir.join(format!("本地 软件{suffix}"));
            std::fs::write(&path, "").unwrap();
            let target = path.to_str().unwrap();
            let run = items;
            for q in [target.to_owned(), format!("  \"{target}\"  ")] {
                let items = run(&q);
                if suffix.ends_with(".txt") {
                    assert!(items.is_empty());
                    continue;
                }
                assert_eq!(items.len(), 1, "{q}");
                assert_eq!(items[0].kind, Kind::App);
                assert_eq!(items[0].action, Action::Launch(target.into()));
            }
            assert!(run(&format!("\"{target}\" /arg")).is_empty());
            assert!(run(&format!("{target} && other.exe")).is_empty());
            std::fs::remove_file(&path).unwrap();
            assert!(run(target).is_empty());
        }
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn default_is_only_app_search_even_for_sentences_and_domains() {
        let index = Index::new(vec![
            crate::search::Entry::new("微信".into(), "wx.lnk".into()),
            crate::search::Entry::new("Total Commander".into(), "tc.lnk".into()),
        ]);
        let mut store = Store::default();
        store.usage.insert("wx.lnk".to_owned(), 2);
        let run = |query| build(query, Some(&index), &store, &Catalog::default());
        for query in [
            "",
            "   ",
            "no such app",
            "项目报告",
            "example.org",
            "https://example.org",
            "find invoice",
            "1/0",
        ] {
            assert!(run(query).is_empty(), "unexpected match for {query}");
        }
        for query in ["微信", "wx", "weixin", "tc"] {
            let items = run(query);
            assert_eq!(items.len(), 1, "{query}");
            assert_eq!(items[0].kind, Kind::App);
        }
    }

    #[test]
    fn calculations_offer_only_the_reusable_result() {
        for expression in ["1+2", "=1+2", "1 + 2 =", "= (1+2) ="] {
            let items = items(expression);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].title, "3");
            assert_eq!(items[0].kind, Kind::Calc);
            assert_eq!(items[0].action, Action::UseResult("3".into()));
        }
    }

    #[test]
    fn modes() {
        assert!(matches!(parse_mode("fy hello"), Mode::Translate("hello")));
        assert!(matches!(parse_mode("/report"), Mode::Plugin("report")));
        for query in ["chrome", "a program", "f report", "7-Zip", "C++", "360"] {
            assert!(matches!(parse_mode(query), Mode::Apps(text) if text == query));
        }
        assert!(matches!(parse_mode("6×4÷2"), Mode::Calc("6×4÷2")));
    }

    #[test]
    fn file_results_only_open_files() {
        let hits = vec![Hit {
            name: "a.txt".into(),
            path: r"C:\x".into(),
            ..Default::default()
        }];
        let items = file_items(&hits, Sort::Relevance);
        assert_eq!(items[0].action, Action::Launch(r"C:\x\a.txt".into()));
        assert!(file_items(&[], Sort::Relevance).is_empty());
    }

    #[test]
    fn commands_require_a_full_match() {
        let run = items;
        for query in ["设置", "settings", " SETTINGS "] {
            assert_eq!(run(query).len(), 1);
            assert_eq!(run(query)[0].glyph, Some(glyph::SETTINGS));
        }
        assert!(run("settings editor").is_empty());
        assert!(run("ex").is_empty());
        assert_eq!(run("quit")[0].action, Action::Quit);
        assert_eq!(run("reindex")[0].action, Action::Reindex);
    }

    #[test]
    fn updates_require_an_explicit_command() {
        for query in ["检查更新", "checkupdate", "  CheckUpdate  "] {
            let results = items(query);
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].title, "检查更新");
            assert_eq!(results[0].kind, Kind::Command);
            assert_eq!(results[0].action, Action::CheckUpdate);
        }
        for query in ["检查更", "更新", "checkupdate now", "/checkupdate"] {
            assert!(items(query).is_empty());
        }
    }

    #[test]
    fn only_an_exact_find_is_a_command() {
        for query in ["find", "FIND", "  find  "] {
            let items = items(query);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].kind, Kind::Command);
            assert_eq!(items[0].action, Action::Find);
        }
        for query in ["fin", "finder", "find test", "/x", "f x"] {
            assert!(items(query).is_empty());
        }
    }

    #[test]
    fn online_actions_require_explicit_prefixes() {
        let run = items;
        assert_eq!(run("gg rust")[0].kind, Kind::Web);
        assert!(run("fy ").is_empty());
        assert_eq!(
            run("fy hello world")[0].action,
            Action::Translate("hello world".into())
        );
        assert!(run("hello world").is_empty());
    }

    #[test]
    fn encodes_queries() {
        assert_eq!(url_encode("a b"), "a%20b");
        assert_eq!(url_encode("中"), "%E4%B8%AD");
    }
}
