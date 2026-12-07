use std::borrow::Cow;

const STAR_IMAGES: &[&str] = &["星点", "星像", "星斑", "恒星的像"];
const MOVEMENT: &[&str] = &["漂移", "偏移", "移动", "位移", "偏离"];
const ANGULAR_UNITS: &[&str] = &["像素", "角秒", "角分", "pixel", "arcsec"];
const STALE_OR_PENDING: &[&str] = &[
    "没有新测量",
    "没有新的测量",
    "无新测量",
    "没有新结果",
    "没有新数据",
    "无新增数据",
    "沿用先前",
    "沿用此前",
    "重复上一",
    "尚未测量",
    "本次未测",
    "计划复测",
    "no new measurement",
    "no new data",
    "same as previously reported",
    "pending measurement",
];

pub(super) struct Topic<'a> {
    pub phrase: &'a str,
    folded: Cow<'a, str>,
    star_drift: bool,
}

pub(super) struct Hit<'a> {
    pub excerpt: &'a str,
    pub offset: u32,
    pub measurement: bool,
}

impl<'a> Topic<'a> {
    pub fn new(phrase: &'a str) -> Self {
        Self {
            phrase,
            folded: ascii_fold(phrase),
            star_drift: contains_any(phrase, STAR_IMAGES) && contains_any(phrase, MOVEMENT),
        }
    }

    pub fn alternate_anchors(&self) -> &[&str] {
        if self.star_drift { STAR_IMAGES } else { &[] }
    }

    pub fn find<'b>(&self, text: &'b str) -> Option<Hit<'b>> {
        let has_topic = if self.star_drift {
            contains_any(text, STAR_IMAGES) && contains_any(text, MOVEMENT)
        } else {
            text.contains(self.phrase)
                || self.phrase.bytes().any(|byte| byte.is_ascii_alphabetic())
                    && ascii_fold(text).contains(self.folded.as_ref())
        };
        if !has_topic {
            return None;
        }
        let mut first = None;
        let mut start = 0;
        let end_marks = text
            .match_indices(['。', '！', '？', '；', '.', '!', '?', ';', '\n'])
            .chain(std::iter::once((text.len(), "")));
        for (boundary, mark) in end_marks {
            if mark == "."
                && text[..boundary].ends_with(|ch: char| ch.is_ascii_digit())
                && text[boundary + 1..].starts_with(|ch: char| ch.is_ascii_digit())
            {
                continue;
            }
            let end = boundary + mark.len();
            let raw = &text[start..end];
            start = end;
            let sentence = raw.trim();
            if sentence.is_empty() || matches!(mark, "?" | "？") {
                continue;
            }
            let folded = ascii_fold(sentence);
            if contains_any(&folded, STALE_OR_PENDING) {
                continue;
            }
            let observed = if self.star_drift
                && contains_any(&folded, STAR_IMAGES)
                && contains_any(&folded, MOVEMENT)
            {
                ANGULAR_UNITS.iter().find_map(|unit| {
                    folded.match_indices(unit).find_map(|(index, _)| {
                        folded[..index]
                            .trim_end()
                            .ends_with(|ch: char| ch.is_ascii_digit())
                            .then_some((index, unit.len()))
                    })
                })
            } else {
                None
            };
            let matching = observed.or_else(|| {
                let index = folded.find(self.folded.as_ref())?;
                let end = index + self.folded.len();
                let extra_words = folded[..index].chars().chain(folded[end..].chars());
                (extra_words
                    .filter(|ch| ch.is_alphanumeric())
                    .take(3)
                    .count()
                    == 3)
                    .then_some((index, self.folded.len()))
            });
            let Some((anchor, length)) = matching else {
                continue;
            };
            let sentence_start = end - raw.trim_start().len();
            let (scope, base, anchor) = if self.star_drift {
                (sentence, sentence_start, anchor)
            } else {
                (text, 0, sentence_start + anchor)
            };
            let from = scope[..anchor]
                .char_indices()
                .rev()
                .nth(79)
                .map_or(0, |(i, _)| i);
            let through = anchor + length;
            let to = scope[through..]
                .char_indices()
                .nth(120)
                .map_or(scope.len(), |(i, _)| through + i);
            let window = &scope[from..to];
            let excerpt = window.trim_start();
            let byte = base + from + window.len() - excerpt.len();
            let hit = Hit {
                excerpt: excerpt.trim_end(),
                offset: u32::try_from(text[..byte].chars().count()).ok()?,
                measurement: observed.is_some(),
            };
            if hit.measurement || !self.star_drift {
                return Some(hit);
            }
            first.get_or_insert(hit);
        }
        first
    }
}

fn contains_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

fn ascii_fold(text: &str) -> Cow<'_, str> {
    if text.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(text.to_ascii_lowercase())
    } else {
        Cow::Borrowed(text)
    }
}
