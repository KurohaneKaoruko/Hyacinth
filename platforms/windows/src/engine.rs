//! ime-core 桥接：词典/设置加载与组字器会话。

use std::path::PathBuf;

use ime_core::composer::Composer;
use ime_core::dict::Dict;
use ime_core::lm::NgramLm;
use ime_core::mode::InputMode;
use ime_core::settings::{ConfigStore, Settings};
use ime_core::viterbi::Pin;

/// 引擎上下文：词典 + 设置 + 组字串状态。
pub struct Engine {
    dict: Dict,
    pub settings: Settings,
    store: ConfigStore,
    /// 组字串（按键原文）。
    pub raw: String,
    /// 逐段修正钉选（字符区间 → 词 ID）。
    pins: Vec<Pin>,
    /// 当前页码（候选翻页）。
    page: usize,
    candidates: Option<Vec<(String, u32)>>,
}

impl Engine {
    /// 词典查找顺序：环境变量 → DLL 同目录 dictionary.bin → 工作区 assets（开发态）。
    fn dict_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("HYACINTH_DICT") {
            let p = PathBuf::from(p);
            if p.exists() {
                return Some(p);
            }
        }
        let module = PathBuf::from(crate::registry::module_path()?);
        let mut dir = module.parent()?.to_path_buf();
        let installed = dir.join("dictionary.bin");
        if installed.is_file() {
            return Some(installed);
        }
        for _ in 0..5 {
            let cand = dir.join("assets").join("dicts").join("hyacinth.dict.bin");
            if cand.exists() {
                return Some(cand);
            }
            dir = dir.parent()?.to_path_buf();
        }
        None
    }

    /// 加载引擎；词典缺失时返回 None（前端报告激活失败）。
    pub fn load() -> Option<Self> {
        let path = Self::dict_path()?;
        let dict = Dict::open(path).ok()?;
        let store = ConfigStore::default_store();
        let settings = store.load_or_init().ok().unwrap_or_default();
        Some(Self {
            dict,
            settings,
            store,
            raw: String::new(),
            pins: Vec::new(),
            page: 0,
            candidates: None,
        })
    }

    /// 重建组字器并重放组字串（Composer 借用词典，按需构造）。
    pub fn with_composer<R>(&self, f: impl FnOnce(&mut Composer<'_>) -> R) -> R {
        let lm = NgramLm::new(&self.dict);
        let mut composer = Composer::new(&self.dict, &lm);
        composer.set_mode(self.settings.mode);
        composer.set_scheme(self.settings.scheme);
        for ch in self.raw.chars() {
            composer.push(ch);
        }
        for &(s, e, w) in &self.pins {
            composer.pin(s, e, w);
        }
        f(&mut composer)
    }

    /// 新一轮组字开始时应用设置，不打断正在选择的候选。
    pub fn reload_settings(&mut self) {
        if let Ok(settings) = self.store.load()
            && self.settings != settings
        {
            self.settings = settings;
            self.page = 0;
            self.candidates = None;
        }
    }
    pub fn push(&mut self, c: char) {
        if self.raw.is_empty() {
            self.reload_settings();
        }
        self.raw.push(c);
        self.page = 0;
        self.candidates = None;
        self.trim_pins();
    }

    pub fn backspace(&mut self) {
        self.raw.pop();
        self.page = 0;
        self.candidates = None;
        self.trim_pins();
    }

    pub fn clear(&mut self) {
        self.raw.clear();
        self.pins.clear();
        self.page = 0;
        self.candidates = None;
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    /// 清除失效钉选（区间越界时）。
    fn trim_pins(&mut self) {
        let n = self.raw.chars().count();
        self.pins.retain(|&(_, e, _)| e <= n);
    }

    /// Ctrl+` 循环切换模式并持久化。
    pub fn cycle_mode(&mut self) -> InputMode {
        self.reload_settings();
        self.settings.mode = self.settings.mode.next();
        self.clear();
        let _ = self.store.save(&self.settings);
        self.settings.mode
    }

    fn decode(&self) -> Vec<(String, u32)> {
        if self.raw.is_empty() {
            return Vec::new();
        }
        self.with_composer(|c| {
            let mut words: Vec<_> = c
                .word_candidates(60)
                .into_iter()
                .map(|w| (w.text, w.word))
                .collect();
            if self.settings.mode == InputMode::Quanpin
                && self.raw.len() > 2
                && let Some(best) = c.sentence_candidates(1).into_iter().next()
                && !words.iter().any(|(text, _)| *text == best.text)
            {
                words.insert(0, (best.text, u32::MAX));
            }
            words
        })
    }

    // 同一组字串只解码一次，翻页、重新定位和选词共用结果。
    pub fn page_items(&mut self) -> (&[(String, u32)], usize, usize) {
        if self.candidates.is_none() {
            self.candidates = Some(self.decode());
        }
        let words = self.candidates.as_deref().unwrap_or_default();
        let per = self.settings.page_size.clamp(1, 9) as usize;
        let total = words.len().div_ceil(per).max(1);
        self.page = self.page.min(total - 1);
        let start = self.page * per;
        (
            &words[start..words.len().min(start + per)],
            self.page,
            total,
        )
    }

    pub fn turn_page(&mut self, forward: bool) {
        let (_, page, total) = self.page_items();
        self.page = if forward {
            (page + 1).min(total - 1)
        } else {
            page.saturating_sub(1)
        };
    }

    /// 钉选「天气 → 田七」式修正：把整句首选中匹配 text 的段替换为 replacement 词。
    #[allow(dead_code)] // 5.4 候选窗「修选」交互接入时启用
    pub fn replace_segment(&mut self, segment_text: &str, replacement: u32) -> bool {
        let slot = self.with_composer(|c| {
            c.sentence_candidates(1).first().and_then(|s| {
                s.slots
                    .iter()
                    .find(|slot| c.word_text(slot.word).is_some_and(|t| t == segment_text))
                    .cloned()
            })
        });
        match slot {
            Some(s) => {
                self.pins
                    .retain(|&(ps, pe, _)| !(ps == s.start && pe == s.end));
                self.candidates = None;
                self.page = 0;
                self.pins.push((s.start, s.end, replacement));
                true
            }
            None => false,
        }
    }
}

#[test]
fn paging_is_bounded_and_edits_invalidate_cache() {
    let mut e = Engine {
        dict: Dict::empty(),
        settings: Settings {
            page_size: 2,
            ..Default::default()
        },
        store: ConfigStore::at(std::env::temp_dir()),
        raw: "ni".into(),
        pins: vec![],
        page: 0,
        candidates: Some(vec![("你".into(), 0), ("尼".into(), 1), ("泥".into(), 2)]),
    };
    e.turn_page(true);
    e.turn_page(true);
    assert_eq!(e.page_items().0[0].0, "泥");
    e.turn_page(false);
    assert_eq!(e.page_items().0[0].0, "你");
    e.push('h');
    assert!(e.candidates.is_none());
    e.backspace();
    assert_eq!(e.raw, "ni");
    e.clear();
    assert!(e.page_items().0.is_empty());
}
