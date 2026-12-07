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
const CONDITIONAL_OR_EXAMPLE: &[&str] = &["如果", "假设", "假如", "若", "示例", "例如", "比如"];
const NEGATION: &[&str] = &["没有", "未", "并非", "无法"];
const NO_MEASUREMENT: &[&str] = &["没有测量", "未测量", "未实测", "未复测", "未经测"];
const FORECASTS: &[&str] = &["预计", "预测", "预期", "预报", "预估"];
const FUTURE_OR_PLAN: &[&str] = &["计划", "可能", "将会", "将在", "将达", "将显示"];
const SIMULATIONS: &[&str] = &["仿真", "模拟"];
const OBSERVATIONS: &[&str] = &[
    "实测",
    "测得",
    "复测结果",
    "观测结果",
    "测量结果",
    "观测到",
    "记录到",
];
const CONTRAST: &[&str] = &["但", "不过", "然而", "而", "却"];
const SENTENCE_END: &[char] = &['。', '！', '？', '；', '.', '!', '?', ';', '\n'];
const CLAUSE_END: &[char] = &['，', ','];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    Topical,
    Observation,
    Forecast,
    Simulation,
    Unconfirmed,
    Conditional,
}

impl Claim {
    fn from_text(text: &str, observed_lead_in: bool) -> Self {
        let observation = OBSERVATIONS.iter().filter_map(|word| text.find(word)).min();
        let before_observation = &text[..observation.unwrap_or(text.len())];
        if contains_any(text, CONDITIONAL_OR_EXAMPLE) {
            Self::Conditional
        } else if contains_any(text, STALE_OR_PENDING) || contains_any(text, NO_MEASUREMENT) {
            Self::Unconfirmed
        } else if contains_any(before_observation, FORECASTS) {
            Self::Forecast
        } else if contains_any(text, FUTURE_OR_PLAN) {
            Self::Unconfirmed
        } else if contains_any(text, SIMULATIONS) {
            Self::Simulation
        } else if !observed_lead_in && contains_any(before_observation, NEGATION) {
            Self::Unconfirmed
        } else if observation.is_some()
            || MOVEMENT.iter().any(|verb| {
                text.match_indices(verb)
                    .any(|(index, _)| text[index + verb.len()..].starts_with('了'))
            })
        {
            Self::Observation
        } else {
            Self::Topical
        }
    }

    fn blocks_measurement(self) -> bool {
        !matches!(self, Self::Topical | Self::Observation)
    }
}

pub(super) struct Topic<'a> {
    pub phrase: &'a str,
    folded: Cow<'a, str>,
    star_drift: bool,
    forecast: bool,
}

pub(super) struct Hit<'a> {
    pub excerpt: &'a str,
    pub offset: u32,
    pub measurement: bool,
}

impl<'a> Topic<'a> {
    pub fn new(phrase: &'a str) -> Self {
        let folded = ascii_fold(phrase);
        let star_drift = is_star_drift(phrase);
        Self {
            phrase,
            forecast: star_drift && contains_any(&folded, FORECASTS),
            folded,
            star_drift,
        }
    }

    pub fn alternate_anchors(&self) -> &[&str] {
        if self.star_drift { STAR_IMAGES } else { &[] }
    }

    pub fn find<'b>(&self, text: &'b str) -> Option<Hit<'b>> {
        let has_topic = if self.star_drift {
            is_star_drift(text)
        } else {
            text.contains(self.phrase)
                || self.phrase.bytes().any(|byte| byte.is_ascii_alphabetic())
                    && ascii_fold(text).contains(self.folded.as_ref())
        };
        if !has_topic {
            return None;
        }
        let mut first = None;
        for (start, sentence) in segments(text, SENTENCE_END) {
            if sentence.ends_with(['?', '？']) {
                continue;
            }
            let folded = ascii_fold(sentence);
            if !self.star_drift {
                if !contains_any(&folded, STALE_OR_PENDING)
                    && let Some((anchor, length)) = self.mention(&folded)
                {
                    return hit(text, text, 0, (start + anchor, length), false);
                }
            } else if is_star_drift(&folded)
                && let Some(hit) = self.drift_evidence(text, start, sentence, &folded)
            {
                if hit.measurement || self.forecast {
                    return Some(hit);
                }
                first.get_or_insert(hit);
            }
        }
        first
    }

    fn mention(&self, sentence: &str) -> Option<(usize, usize)> {
        let index = sentence.find(self.folded.as_ref())?;
        let end = index + self.folded.len();
        let extra_words = sentence[..index].chars().chain(sentence[end..].chars());
        (extra_words
            .filter(|ch| ch.is_alphanumeric())
            .take(3)
            .count()
            == 3)
            .then_some((index, self.folded.len()))
    }

    fn drift_evidence<'b>(
        &self,
        text: &'b str,
        base: usize,
        sentence: &'b str,
        folded: &str,
    ) -> Option<Hit<'b>> {
        let has_qualifiers = segments(folded, CLAUSE_END)
            .any(|(_, clause)| Claim::from_text(clause, false).blocks_measurement());
        let mut qualifier = Claim::Topical;
        let mut qualifier_start = 0;
        let mut prior_drift = false;
        let mut related = None;
        for (start, clause) in segments(folded, CLAUSE_END) {
            let claim = Claim::from_text(clause, qualifier == Claim::Observation);
            let contrast = CONTRAST.iter().any(|word| clause.starts_with(word));
            let new_observation = claim == Claim::Observation
                && contains_any(clause, OBSERVATIONS)
                && match qualifier {
                    Claim::Forecast => {
                        let lead_in =
                            folded[qualifier_start..start].trim_end_matches(|ch: char| {
                                ch.is_whitespace() || "，,：:".contains(ch)
                            });
                        !FORECASTS.iter().any(|cue| lead_in.ends_with(cue))
                    }
                    Claim::Unconfirmed => true,
                    _ => false,
                };
            // A conditional can cover several clauses, including the consequence after a comma.
            if qualifier != Claim::Conditional
                && (contrast
                    || new_observation
                    || qualifier == Claim::Topical
                    || claim.blocks_measurement())
            {
                qualifier = claim;
                qualifier_start = start;
            }
            let quantity = angular_quantity(clause);
            let drift = is_star_drift(clause);
            let relevant = drift
                || prior_drift
                    && quantity.is_some_and(|(index, _)| observation_shorthand(clause, index));
            prior_drift = drift;
            let measurement = qualifier == Claim::Observation && !self.forecast && relevant;
            let anchor = if measurement {
                quantity
            } else if related.is_none()
                && drift
                && (self.forecast && qualifier == Claim::Forecast
                    || !self.forecast && qualifier == Claim::Simulation)
            {
                star_image(clause)
            } else {
                None
            };
            if let Some((anchor, length)) = anchor {
                let (from, to) = if has_qualifiers {
                    let end = start + clause.trim_end_matches(CLAUSE_END).trim_end().len();
                    (qualifier_start, end)
                } else {
                    (0, sentence.len())
                };
                let candidate = hit(
                    text,
                    &sentence[from..to],
                    base + from,
                    (start + anchor - from, length),
                    measurement,
                );
                if measurement || self.forecast {
                    return candidate;
                }
                related = related.or(candidate);
            }
            if quantity.is_some()
                && qualifier != Claim::Conditional
                && (relevant || qualifier == Claim::Observation)
            {
                qualifier = Claim::Topical;
            }
        }
        related.or_else(|| {
            if has_qualifiers || self.forecast {
                return None;
            }
            let anchor = self.mention(folded)?;
            hit(text, sentence, base, anchor, false)
        })
    }
}

fn segments<'a>(
    text: &'a str,
    separators: &'static [char],
) -> impl Iterator<Item = (usize, &'a str)> {
    let mut start = 0;
    text.match_indices(separators)
        .filter(|(index, mark)| {
            !(matches!(*mark, "." | ",")
                && text[..*index].ends_with(|ch: char| ch.is_ascii_digit())
                && text[index + 1..].starts_with(|ch: char| ch.is_ascii_digit()))
        })
        .chain(std::iter::once((text.len(), "")))
        .filter_map(move |(boundary, mark)| {
            let end = boundary + mark.len();
            let trimmed = text[start..end].trim_start();
            start = end;
            (!trimmed.is_empty()).then_some((end - trimmed.len(), trimmed.trim_end()))
        })
}

fn hit<'a>(
    text: &str,
    scope: &'a str,
    base: usize,
    (anchor, length): (usize, usize),
    measurement: bool,
) -> Option<Hit<'a>> {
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
    Some(Hit {
        excerpt: excerpt.trim_end(),
        offset: u32::try_from(text[..byte].chars().count()).ok()?,
        measurement,
    })
}

fn is_star_drift(text: &str) -> bool {
    contains_any(text, STAR_IMAGES) && contains_any(text, MOVEMENT)
}

fn star_image(text: &str) -> Option<(usize, usize)> {
    STAR_IMAGES
        .iter()
        .find_map(|image| text.find(image).map(|index| (index, image.len())))
}

fn angular_quantity(text: &str) -> Option<(usize, usize)> {
    ANGULAR_UNITS.iter().find_map(|unit| {
        text.match_indices(unit).find_map(|(index, _)| {
            text[..index]
                .trim_end()
                .ends_with(|ch: char| ch.is_ascii_digit())
                .then_some((index, unit.len()))
        })
    })
}

fn observation_shorthand(clause: &str, unit: usize) -> bool {
    // "实测仅为 0.8 像素" can refer to the star drift in the preceding clause.
    let label = clause[..unit]
        .trim_end()
        .trim_end_matches(|ch: char| ch.is_ascii_digit() || ".+-".contains(ch))
        .trim_end();
    let label = CONTRAST
        .iter()
        .find_map(|word| label.strip_prefix(word))
        .unwrap_or(label)
        .trim_start();
    OBSERVATIONS.iter().any(|marker| {
        label
            .strip_prefix(marker)
            .is_some_and(|tail| ["", "为", "约", "约为", "仅为", "只有"].contains(&tail.trim()))
    })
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

#[cfg(test)]
mod tests {
    use super::Topic;

    #[test]
    fn watch_stays_quiet_for_unconfirmed_star_drift() {
        let watch = Topic::new("星点漂移");
        for text in [
            "预计恒星像的质心将在十分钟内移动 1.3 像素。",
            "星点漂移预计为 1.3 像素。",
            "计划复测星点漂移是否达到 1.3 像素。",
            "复测并未发现恒星像的质心移动了 1.3 像素。",
            "本次没有新测量，沿用先前记录中的星点漂移 1.3 像素。",
            "如果跟踪失效，恒星像的质心移动了 1.3 像素，就记录下来。",
            "示例：如果实测星点漂移为 1.3 像素，则标记为超限。",
            "示例：如果导星稳定，但实测星点漂移为 1.3 像素，则重试。",
            "预计，复测结果将显示恒星像的质心移动了 1.3 像素。",
        ] {
            assert!(watch.find(text).is_none(), "{text}");
        }
    }

    #[test]
    fn forecast_watch_and_simulation_results_have_related_evidence() {
        let forecast = "预计恒星像的质心将在十分钟内移动 1.3 像素。";
        let hit = Topic::new("星点漂移预测").find(forecast).unwrap();
        assert_eq!(hit.excerpt, forecast);
        assert!(!hit.measurement);
        assert!(
            Topic::new("星点漂移预测")
                .find("实测星点漂移 0.8 像素。")
                .is_none()
        );

        let simulation = "仿真结果：恒星像的质心在十分钟内移动了 1.3 像素。";
        let hit = Topic::new("星点漂移").find(simulation).unwrap();
        assert_eq!(hit.excerpt, simulation);
        assert!(!hit.measurement);
    }

    #[test]
    fn mixed_claims_cite_the_observed_value_and_character_offset() {
        let watch = Topic::new("星点漂移");
        for (prefix, observed, suffix) in [
            (
                "🔭 先记模型输出。\n预计恒星像的质心将在十分钟内移动 1.3 像素，",
                "复测结果：恒星像的质心在十分钟内移动了 0.8 像素。",
                "",
            ),
            (
                "预计星点漂移为 1.3 像素，",
                "实测仅为 0.8 像素",
                "，模型预计升至 1.5 像素。",
            ),
            ("预计跟踪误差会变化，", "实测恒星像偏移 0.8 像素。", ""),
            (
                "尚未测得最终结果，但已完成的十分钟记录显示。\n",
                "观测到恒星像的质心移动了 0.8 像素。",
                "下次预计移动 1.3 像素。",
            ),
        ] {
            let text = format!("{prefix}{observed}{suffix}");
            let hit = watch.find(&text).unwrap();
            assert!(hit.measurement, "{text}");
            assert_eq!(hit.excerpt, observed, "{text}");
            assert_eq!(hit.offset as usize, prefix.chars().count(), "{text}");
        }
    }

    #[test]
    fn an_observed_upper_bound_remains_measurement_evidence() {
        let watch = Topic::new("星点漂移");
        for text in [
            "实测没有发现恒星像的质心移动超过 1.3 像素。",
            "复测结果，未发现恒星像的质心移动超过 1.3 像素。",
        ] {
            let hit = watch.find(text).unwrap();
            assert!(hit.measurement, "{text}");
            assert_eq!(hit.excerpt, text, "{text}");
        }
    }
}
