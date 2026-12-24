use crate::aliases::{AliasIndex, PhraseMatch};
use crate::normalize::{normalize_token, tokenize};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// Cue words normalized once; they are compared with every token of every paragraph.
static REPORTING_CUES_NORMALIZED: LazyLock<Vec<String>> = LazyLock::new(|| {
    REPORTING_CUES
        .iter()
        .map(|c| normalize_token(c.token))
        .collect()
});

static CONTENT_CUES_NORMALIZED: LazyLock<Vec<(&'static str, Vec<String>)>> = LazyLock::new(|| {
    CONTENT_CUES
        .iter()
        .map(|(label, cues)| (*label, cues.iter().map(|c| normalize_token(c)).collect()))
        .collect()
});

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributionSignal {
    pub cue: String,
    pub kind: String,
    pub basis: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementAnalysis {
    pub speaker_subjects: Vec<String>,
    pub mentioned_objects: Vec<String>,
    pub content_labels: Vec<String>,
    pub attribution: Option<AttributionSignal>,
}

impl StatementAnalysis {
    pub fn retrieval_slate(&self, query: &QueryIntent) -> RetrievalSlate {
        if query.speaker_keys.is_empty() {
            return RetrievalSlate::default();
        }

        let subject_matches = overlap_count(&self.speaker_subjects, &query.speaker_keys);
        let content_matches = overlap_count(&self.content_labels, &query.content_labels);
        let intent_family_matches = overlap_count(
            &content_intent_families(&self.content_labels),
            &content_intent_families(&query.content_labels),
        );
        let mention_matches = if self.attribution.is_some() {
            overlap_count(&self.mentioned_objects, &query.speaker_keys)
        } else {
            0
        };
        let has_content_signal = content_matches > 0 || intent_family_matches > 0;
        let tier = if subject_matches > 0 && (query.content_labels.is_empty() || has_content_signal)
        {
            3
        } else if subject_matches > 0 {
            2
        } else if mention_matches > 0 {
            1
        } else {
            0
        };

        RetrievalSlate {
            tier,
            subject_matches,
            content_matches,
            intent_family_matches,
            mention_matches,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueryIntent {
    pub speaker_keys: Vec<String>,
    pub content_labels: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct RetrievalSlate {
    pub tier: u8,
    pub subject_matches: usize,
    pub content_matches: usize,
    pub intent_family_matches: usize,
    pub mention_matches: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ArticleAliasContext {
    short_refs: HashMap<String, Option<String>>,
    max_short_len: usize,
    last_explicit_speaker: Option<ContextSpeaker>,
}

#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub struct StatementSignals {
    pub doc_id: String,
    pub base_score: f64,
    pub speaker_subjects: Vec<String>,
    pub mentioned_objects: Vec<String>,
    pub content_labels: Vec<String>,
    pub attribution: Option<AttributionSignal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReportingCue {
    token: &'static str,
    label: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CueMode {
    Standard,
    Perspective,
}

#[derive(Clone, Debug)]
struct CueMatch {
    text: String,
    label: &'static str,
    start: usize,
    end: usize,
    mode: CueMode,
}

#[derive(Clone, Debug)]
struct ResolvedAttribution {
    signal: AttributionSignal,
    key: String,
    explicit: bool,
    gender: Option<SpeakerGender>,
}

#[derive(Clone, Debug)]
struct ContextSpeaker {
    key: String,
    gender: Option<SpeakerGender>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpeakerGender {
    Masculine,
    Feminine,
}

const REPORTING_CUES: &[ReportingCue] = &[
    ReportingCue {
        token: "قال",
        label: "reporting",
    },
    ReportingCue {
        token: "قالت",
        label: "reporting",
    },
    ReportingCue {
        token: "يقول",
        label: "reporting",
    },
    ReportingCue {
        token: "ترى",
        label: "stance",
    },
    ReportingCue {
        token: "يرى",
        label: "stance",
    },
    ReportingCue {
        token: "ذكرت",
        label: "reporting",
    },
    ReportingCue {
        token: "ذكر",
        label: "reporting",
    },
    ReportingCue {
        token: "اضاف",
        label: "reporting",
    },
    ReportingCue {
        token: "اضافت",
        label: "reporting",
    },
    ReportingCue {
        token: "اوضح",
        label: "reporting",
    },
    ReportingCue {
        token: "اوضحت",
        label: "reporting",
    },
    ReportingCue {
        token: "صرح",
        label: "reporting",
    },
    ReportingCue {
        token: "صرحت",
        label: "reporting",
    },
    ReportingCue {
        token: "شدد",
        label: "stance",
    },
    ReportingCue {
        token: "شددت",
        label: "stance",
    },
    ReportingCue {
        token: "اعتبر",
        label: "stance",
    },
    ReportingCue {
        token: "اعتبرت",
        label: "stance",
    },
    ReportingCue {
        token: "اكد",
        label: "stance",
    },
    ReportingCue {
        token: "اكدت",
        label: "stance",
    },
    ReportingCue {
        token: "نفى",
        label: "stance",
    },
    ReportingCue {
        token: "نفت",
        label: "stance",
    },
    ReportingCue {
        token: "اتهم",
        label: "stance",
    },
    ReportingCue {
        token: "اتهمت",
        label: "stance",
    },
    ReportingCue {
        token: "دعا",
        label: "stance",
    },
    ReportingCue {
        token: "دعت",
        label: "stance",
    },
    ReportingCue {
        token: "طالب",
        label: "stance",
    },
    ReportingCue {
        token: "طالبت",
        label: "stance",
    },
    ReportingCue {
        token: "ناشد",
        label: "stance",
    },
    ReportingCue {
        token: "ناشدت",
        label: "stance",
    },
    ReportingCue {
        token: "حث",
        label: "stance",
    },
    ReportingCue {
        token: "حثت",
        label: "stance",
    },
    ReportingCue {
        token: "طلب",
        label: "stance",
    },
    ReportingCue {
        token: "طلبت",
        label: "stance",
    },
    ReportingCue {
        token: "said",
        label: "reporting",
    },
    ReportingCue {
        token: "says",
        label: "reporting",
    },
    ReportingCue {
        token: "stated",
        label: "reporting",
    },
    ReportingCue {
        token: "reported",
        label: "reporting",
    },
    ReportingCue {
        token: "according",
        label: "stance",
    },
    ReportingCue {
        token: "view",
        label: "stance",
    },
    ReportingCue {
        token: "заявил",
        label: "reporting",
    },
    ReportingCue {
        token: "заявила",
        label: "reporting",
    },
    ReportingCue {
        token: "сказал",
        label: "reporting",
    },
    ReportingCue {
        token: "сказала",
        label: "reporting",
    },
    ReportingCue {
        token: "сообщил",
        label: "reporting",
    },
    ReportingCue {
        token: "сообщила",
        label: "reporting",
    },
    ReportingCue {
        token: "считает",
        label: "stance",
    },
    ReportingCue {
        token: "считала",
        label: "stance",
    },
    ReportingCue {
        token: "подчеркнул",
        label: "stance",
    },
    ReportingCue {
        token: "подчеркнула",
        label: "stance",
    },
    ReportingCue {
        token: "подтвердил",
        label: "stance",
    },
    ReportingCue {
        token: "подтвердила",
        label: "stance",
    },
    ReportingCue {
        token: "отрицал",
        label: "stance",
    },
    ReportingCue {
        token: "отрицала",
        label: "stance",
    },
];

const CONTENT_CUES: &[(&str, &[&str])] = &[
    (
        "reason",
        &[
            "سبب",
            "بسبب",
            "لان",
            "لانه",
            "لذلك",
            "причин",
            "изза",
            "потому",
            "задержк",
        ],
    ),
    (
        "priority",
        &[
            "اولو",
            "اولويه",
            "اعطي",
            "اعطاء",
            "عاجل",
            "الاهم",
            "важн",
            "срочн",
            "priorit",
            "приоритет",
            "первоочеред",
        ],
    ),
    (
        "action",
        &[
            "خطه",
            "خطة",
            "اجراء",
            "تنفيذ",
            "اخلاء",
            "مهمه",
            "مهام",
            "эвакуац",
            "план",
            "действ",
            "мер",
            "задач",
            "task",
        ],
    ),
    (
        "condition",
        &[
            "اذا",
            "ان",
            "لو",
            "حاله",
            "если",
            "услов",
            "при",
            "when",
            "if",
        ],
    ),
    (
        "demand",
        &[
            "طالب",
            "طالبت",
            "دعا",
            "دعت",
            "ناشد",
            "ناشدت",
            "حث",
            "حثت",
            "طلب",
            "طلبت",
            "призва",
            "потребова",
            "попрос",
            "urge",
            "call",
            "request",
            "demand",
        ],
    ),
    (
        "necessity",
        &[
            "ضرور",
            "يجب",
            "ينبغي",
            "لازم",
            "must",
            "should",
            "need",
            "necessary",
            "необходим",
            "следует",
            "долж",
            "обяз",
        ],
    ),
    (
        "objective",
        &["هدف", "اهداف", "غايه", "цель", "цел", "goal", "objective"],
    ),
    (
        "recommendation",
        &[
            "اوص",
            "نصح",
            "وصى",
            "рекоменд",
            "совет",
            "suggest",
            "recommend",
        ],
    ),
    (
        "judgment",
        &[
            "اعتبر",
            "اعتبرت",
            "يرى",
            "ترى",
            "حذر",
            "حذرت",
            "انتقد",
            "انتقدت",
            "critic",
            "warn",
            "считает",
            "оцен",
            "предупред",
        ],
    ),
    (
        "question",
        &[
            "سؤال",
            "مساله",
            "مسألة",
            "استفس",
            "تساءل",
            "سأل",
            "question",
            "asked",
            "спрос",
            "вопрос",
        ],
    ),
];

#[cfg(test)]
impl StatementSignals {
    #[cfg(test)]
    fn invented(
        doc_id: &str,
        base_score: f64,
        speaker_subjects: Vec<&str>,
        mentioned_objects: Vec<&str>,
        content_labels: Vec<&str>,
        attribution: Option<(&str, &str)>,
    ) -> Self {
        Self {
            doc_id: doc_id.to_string(),
            base_score,
            speaker_subjects: speaker_subjects
                .into_iter()
                .map(|s| s.to_string())
                .collect(),
            mentioned_objects: mentioned_objects
                .into_iter()
                .map(|s| s.to_string())
                .collect(),
            content_labels: content_labels.into_iter().map(|s| s.to_string()).collect(),
            attribution: attribution.map(|(cue, kind)| AttributionSignal {
                cue: cue.to_string(),
                kind: kind.to_string(),
                basis: "explicit".to_string(),
            }),
        }
    }
}

pub fn parse_query_intent(query: &str, aliases: &AliasIndex) -> QueryIntent {
    let tokens = tokenize(query);
    let phrase_matches = aliases.phrase_matches_in_tokens(&tokens);
    let speaker_keys = phrase_keys_from_matches(&collect_person_mentions(&tokens, &phrase_matches));
    let content_labels = classify_content_labels(&tokens);
    QueryIntent {
        speaker_keys,
        content_labels,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn analyze_statement(text: &str, aliases: &AliasIndex) -> StatementAnalysis {
    let mut context = ArticleAliasContext::default();
    analyze_statement_with_context(text, aliases, &mut context)
}

pub fn analyze_statement_with_context(
    text: &str,
    aliases: &AliasIndex,
    context: &mut ArticleAliasContext,
) -> StatementAnalysis {
    let tokens = tokenize(text);
    if tokens.is_empty() {
        return StatementAnalysis::default();
    }
    let phrase_matches = aliases.phrase_matches_in_tokens(&tokens);
    let mentions = collect_person_mentions(&tokens, &phrase_matches);
    let attribution = detect_attribution(text, &tokens, &mentions, context);
    let speaker_subjects = attribution
        .as_ref()
        .map(|resolved| vec![resolved.key.clone()])
        .unwrap_or_default();
    let mentioned_objects = mentions
        .iter()
        .map(|m| m.key.clone())
        .filter(|k| !speaker_subjects.contains(k))
        .collect::<Vec<_>>();
    let mut content_labels = classify_content_labels(&tokens);
    if attribution.is_some() && !content_labels.iter().any(|l| l == "reporting") {
        content_labels.push("reporting".to_string());
    }
    content_labels.sort();
    content_labels.dedup();
    let result = StatementAnalysis {
        speaker_subjects,
        mentioned_objects,
        content_labels,
        attribution: attribution.as_ref().map(|resolved| resolved.signal.clone()),
    };
    context.observe_full_mentions(&phrase_matches, aliases);
    context.observe_attribution(attribution.as_ref());
    result
}

#[cfg(test)]
pub fn rerank_statement_candidates(
    candidates: &[StatementSignals],
    query: &QueryIntent,
) -> Vec<String> {
    let mut scored: Vec<(String, f64, usize)> = candidates
        .iter()
        .enumerate()
        .map(|(idx, c)| (c.doc_id.clone(), c.base_score, idx))
        .collect();
    scored.sort_by(|a, b| {
        let a_sig = &candidates[a.2];
        let b_sig = &candidates[b.2];
        let a_slate = StatementAnalysis {
            speaker_subjects: a_sig.speaker_subjects.clone(),
            mentioned_objects: a_sig.mentioned_objects.clone(),
            content_labels: a_sig.content_labels.clone(),
            attribution: a_sig.attribution.clone(),
        }
        .retrieval_slate(query);
        let b_slate = StatementAnalysis {
            speaker_subjects: b_sig.speaker_subjects.clone(),
            mentioned_objects: b_sig.mentioned_objects.clone(),
            content_labels: b_sig.content_labels.clone(),
            attribution: b_sig.attribution.clone(),
        }
        .retrieval_slate(query);
        b_slate
            .cmp(&a_slate)
            .then_with(|| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal))
            .then_with(|| a.2.cmp(&b.2))
    });
    scored.into_iter().map(|(id, _, _)| id).collect()
}

#[derive(Clone, Debug)]
struct PersonMention {
    key: String,
    start: usize,
    end: usize,
}

fn collect_person_mentions(
    tokens: &[String],
    phrase_matches: &[PhraseMatch],
) -> Vec<PersonMention> {
    let mut mentions: Vec<PersonMention> = phrase_matches
        .iter()
        .map(|m| PersonMention {
            key: m.key.clone(),
            start: m.start,
            end: m.end,
        })
        .collect();

    let mut trailing_name_map: HashMap<String, String> = HashMap::new();
    for m in phrase_matches {
        if let Some(last) = m.tokens.last() {
            trailing_name_map.insert(last.clone(), m.key.clone());
        }
    }

    for (idx, token) in tokens.iter().enumerate() {
        if phrase_matches.iter().any(|m| idx >= m.start && idx < m.end) {
            continue;
        }
        if let Some(key) = trailing_name_map.get(token) {
            let has_prior_full = phrase_matches.iter().any(|m| {
                m.key == *key
                    && m.start < idx
                    && m.tokens.len() >= 2
                    && matches_local_reference_window(m, idx)
            });
            if has_prior_full {
                mentions.push(PersonMention {
                    key: key.clone(),
                    start: idx,
                    end: idx + 1,
                });
            }
        }
    }

    mentions.sort_by_key(|m| (m.start, m.end));
    mentions.dedup_by(|a, b| a.key == b.key && a.start == b.start && a.end == b.end);
    mentions
}

fn matches_local_reference_window(m: &PhraseMatch, idx: usize) -> bool {
    idx.saturating_sub(m.end) <= 8
}

fn detect_attribution(
    text: &str,
    tokens: &[String],
    mentions: &[PersonMention],
    context: &ArticleAliasContext,
) -> Option<ResolvedAttribution> {
    let mut speaker_keys = Vec::new();
    let mut picked: Option<ResolvedAttribution> = None;
    for (idx, _) in tokens.iter().enumerate() {
        let Some(cue) = attribution_cue_at(tokens, idx, mentions) else {
            continue;
        };
        let Some(speaker) = resolve_speaker_for_cue(&cue, tokens, mentions, context) else {
            continue;
        };
        if !speaker_keys.contains(&speaker.key) {
            speaker_keys.push(speaker.key.clone());
        }
        if picked.is_none() {
            let kind = if has_direct_quote_marks(text) {
                "direct"
            } else {
                "indirect"
            };
            picked = Some(ResolvedAttribution {
                signal: AttributionSignal {
                    cue: cue.text.clone(),
                    kind: kind.to_string(),
                    basis: if speaker.explicit {
                        "explicit".to_string()
                    } else {
                        "inherited".to_string()
                    },
                },
                key: speaker.key.clone(),
                explicit: speaker.explicit,
                gender: speaker.gender,
            });
        }
    }
    if speaker_keys.len() > 1 {
        return None;
    }
    picked
}

#[derive(Clone, Debug)]
struct ResolvedSpeaker {
    key: String,
    explicit: bool,
    gender: Option<SpeakerGender>,
}

fn resolve_speaker_for_cue(
    cue: &CueMatch,
    tokens: &[String],
    mentions: &[PersonMention],
    context: &ArticleAliasContext,
) -> Option<ResolvedSpeaker> {
    if let Some(explicit) = explicit_speaker_for_cue(cue, tokens, mentions, context) {
        return Some(ResolvedSpeaker {
            key: explicit.key.clone(),
            explicit: true,
            gender: cue_gender(tokens, cue),
        });
    }
    if let Some(explicit) = resolve_suffix_speaker_for_cue(cue, tokens, context) {
        return Some(ResolvedSpeaker {
            key: explicit.key,
            explicit: true,
            gender: cue_gender(tokens, cue),
        });
    }
    if cue_supports_inherited_subject(cue, tokens, mentions) {
        return resolve_contextual_speaker(context).filter(|speaker| {
            speaker.gender.is_none() || cue_gender(tokens, cue) == speaker.gender
        });
    }
    None
}

fn explicit_speaker_for_cue(
    cue: &CueMatch,
    tokens: &[String],
    mentions: &[PersonMention],
    context: &ArticleAliasContext,
) -> Option<PersonMention> {
    if cue.mode == CueMode::Perspective {
        return resolve_perspective_speaker_for_cue(cue, tokens, mentions, context);
    }
    let cue_idx = cue.end.saturating_sub(1);
    let after = mentions
        .iter()
        .filter(|m| m.start >= cue.end && m.start.saturating_sub(cue_idx) <= 6)
        .filter(|m| {
            if m.start == 0 {
                return true;
            }
            !is_object_preposition(&tokens[m.start - 1])
        })
        .min_by_key(|m| (m.start - cue_idx, m.start));
    let before = mentions
        .iter()
        .filter(|m| m.end <= cue_idx + 1 && (cue_idx + 1).saturating_sub(m.end) <= 4)
        .max_by_key(|m| m.end);
    match (after, before) {
        (Some(a), Some(b)) => {
            let after_dist = a.start - cue_idx;
            let before_dist = (cue_idx + 1).saturating_sub(b.end);
            if after_dist <= before_dist + 1 {
                Some(a.clone())
            } else {
                Some(b.clone())
            }
        }
        (Some(a), None) => Some(a.clone()),
        (None, Some(b)) => Some(b.clone()),
        (None, None) => None,
    }
}

fn resolve_perspective_speaker_for_cue(
    cue: &CueMatch,
    tokens: &[String],
    mentions: &[PersonMention],
    context: &ArticleAliasContext,
) -> Option<PersonMention> {
    let mention = mentions
        .iter()
        .filter(|m| m.start >= cue.end && m.start.saturating_sub(cue.end) <= 2)
        .min_by_key(|m| (m.start, m.end));
    if let Some(mention) = mention {
        if has_perspective_proposition(tokens, mention.end) {
            return Some(mention.clone());
        }
        return None;
    }
    let (key, end) = context.resolve_suffix(tokens, cue.end)?;
    if !has_perspective_proposition(tokens, end) {
        return None;
    }
    Some(PersonMention {
        key,
        start: cue.end,
        end,
    })
}

fn resolve_contextual_speaker(context: &ArticleAliasContext) -> Option<ResolvedSpeaker> {
    let speaker = context.last_explicit_speaker.as_ref()?;
    Some(ResolvedSpeaker {
        key: speaker.key.clone(),
        explicit: false,
        gender: speaker.gender,
    })
}

fn resolve_suffix_speaker_for_cue(
    cue: &CueMatch,
    tokens: &[String],
    context: &ArticleAliasContext,
) -> Option<PersonMention> {
    if context.short_refs.is_empty() {
        return None;
    }
    let max_start = (cue.end + 4).min(tokens.len());
    for start in cue.end..max_start {
        if start > 0 && is_object_preposition(&tokens[start - 1]) {
            continue;
        }
        if let Some((key, end)) = context.resolve_suffix(tokens, start) {
            return Some(PersonMention { key, start, end });
        }
    }
    None
}

fn cue_supports_inherited_subject(
    cue: &CueMatch,
    tokens: &[String],
    mentions: &[PersonMention],
) -> bool {
    cue.mode != CueMode::Perspective
        && matches!(cue.label, "stance" | "reporting")
        && continuation_predicate_gender(tokens, cue).is_some()
        && continuation_has_clear_complement(tokens, cue)
        && !mentions
            .iter()
            .any(|m| m.start > cue.start && m.start.saturating_sub(cue.start) <= 3)
}

fn attribution_cue_at(
    tokens: &[String],
    idx: usize,
    mentions: &[PersonMention],
) -> Option<CueMatch> {
    let reporting = REPORTING_CUES_NORMALIZED
        .iter()
        .position(|cue| token_matches_cue(&tokens[idx], cue))
        .map(|i| &REPORTING_CUES[i]);
    if let Some(cue) = reporting {
        return Some(CueMatch {
            text: tokens[idx].clone(),
            label: cue.label,
            start: idx,
            end: idx + 1,
            mode: CueMode::Standard,
        });
    }
    if let Some(cue) = perspective_cue_at(tokens, idx, mentions) {
        return Some(cue);
    }
    if idx + 1 < tokens.len() {
        match (tokens[idx].as_str(), tokens[idx + 1].as_str()) {
            ("по", "словам") => {
                return Some(CueMatch {
                    text: "по словам".to_string(),
                    label: "stance",
                    start: idx,
                    end: idx + 2,
                    mode: CueMode::Perspective,
                })
            }
            ("по", "мнению") => {
                return Some(CueMatch {
                    text: "по мнению".to_string(),
                    label: "stance",
                    start: idx,
                    end: idx + 2,
                    mode: CueMode::Perspective,
                })
            }
            ("في", "راي") => {
                return Some(CueMatch {
                    text: "في راي".to_string(),
                    label: "stance",
                    start: idx,
                    end: idx + 2,
                    mode: CueMode::Perspective,
                })
            }
            _ => {}
        }
    }
    None
}

fn perspective_cue_at(
    tokens: &[String],
    idx: usize,
    mentions: &[PersonMention],
) -> Option<CueMatch> {
    if tokens[idx] == "بالنسبه" {
        if idx + 1 < tokens.len() && matches!(tokens[idx + 1].as_str(), "الى" | "الي") {
            return Some(CueMatch {
                text: "بالنسبة إلى".to_string(),
                label: "stance",
                start: idx,
                end: idx + 2,
                mode: CueMode::Perspective,
            });
        }
        if mentions.iter().any(|m| m.start == idx + 1) {
            return Some(CueMatch {
                text: "بالنسبة ل".to_string(),
                label: "stance",
                start: idx,
                end: idx + 1,
                mode: CueMode::Perspective,
            });
        }
    }
    if tokens[idx] == "بحسب" {
        return Some(CueMatch {
            text: "بحسب".to_string(),
            label: "stance",
            start: idx,
            end: idx + 1,
            mode: CueMode::Perspective,
        });
    }
    if tokens[idx].starts_with("وفق") {
        return Some(CueMatch {
            text: "وفقاً ل".to_string(),
            label: "stance",
            start: idx,
            end: idx + 1,
            mode: CueMode::Perspective,
        });
    }
    if idx + 2 < tokens.len()
        && tokens[idx] == "من"
        && tokens[idx + 1] == "وجهه"
        && tokens[idx + 2] == "نظر"
    {
        return Some(CueMatch {
            text: "من وجهة نظر".to_string(),
            label: "stance",
            start: idx,
            end: idx + 3,
            mode: CueMode::Perspective,
        });
    }
    None
}

fn token_matches_cue(token: &str, cue: &str) -> bool {
    token == cue
        || token
            .strip_prefix('و')
            .or_else(|| token.strip_prefix('ف'))
            .is_some_and(|rest| rest == cue)
}

fn has_direct_quote_marks(text: &str) -> bool {
    ['"', '«', '»', '“', '”'].iter().any(|q| text.contains(*q))
}

fn is_object_preposition(token: &str) -> bool {
    matches!(
        token,
        "عن" | "الى"
            | "الي"
            | "حول"
            | "بشان"
            | "بشأن"
            | "ل"
            | "о"
            | "об"
            | "обо"
            | "про"
            | "к"
    )
}

impl ArticleAliasContext {
    fn observe_full_mentions(&mut self, phrase_matches: &[PhraseMatch], aliases: &AliasIndex) {
        for m in phrase_matches {
            if m.tokens.len() < 2 {
                continue;
            }
            for seq in aliases.phrase_sequences_for_key(&m.key) {
                if seq.len() < 2 {
                    continue;
                }
                for suffix_len in 1..seq.len() {
                    let suffix = &seq[seq.len() - suffix_len..];
                    self.max_short_len = self.max_short_len.max(suffix.len());
                    let joined = suffix.join("\u{1f}");
                    match self.short_refs.get(&joined) {
                        Some(Some(existing)) if existing == &m.key => {}
                        Some(_) => {
                            self.short_refs.insert(joined, None);
                        }
                        None => {
                            self.short_refs.insert(joined, Some(m.key.clone()));
                        }
                    }
                }
            }
        }
    }

    fn resolve_suffix(&self, tokens: &[String], start: usize) -> Option<(String, usize)> {
        let max_len = self.max_short_len.min(tokens.len().saturating_sub(start));
        for len in (1..=max_len).rev() {
            let joined = tokens[start..start + len].join("\u{1f}");
            if let Some(Some(key)) = self.short_refs.get(&joined) {
                return Some((key.clone(), start + len));
            }
        }
        None
    }

    fn observe_attribution(&mut self, attribution: Option<&ResolvedAttribution>) {
        self.last_explicit_speaker = attribution.and_then(|resolved| {
            if resolved.explicit {
                Some(ContextSpeaker {
                    key: resolved.key.clone(),
                    gender: resolved.gender,
                })
            } else {
                None
            }
        });
    }
}

fn has_perspective_proposition(tokens: &[String], mention_end: usize) -> bool {
    let tail = &tokens[mention_end..];
    if tail.len() < 2 {
        return false;
    }
    if tail[0] == "فان" || tail[0] == "ان" {
        return true;
    }
    tail.iter()
        .any(|token| !is_non_propositional_tail_token(token))
}

fn continuation_has_clear_complement(tokens: &[String], cue: &CueMatch) -> bool {
    let Some(next) = tokens.get(cue.end) else {
        return false;
    };
    if has_direct_quote_marks(next) {
        return true;
    }
    let normalized = normalize_token(next);
    matches_normalized_token(
        &normalized,
        &[
            "ان", "فان", "بان", "الى", "الي", "على", "عن", "حول", "بشان", "بشأن",
        ],
    ) || normalized
        .strip_prefix('ب')
        .is_some_and(|rest| rest.chars().count() >= 3)
        || normalized
            .strip_prefix('ل')
            .is_some_and(|rest| rest.chars().count() >= 3)
}

fn is_non_propositional_tail_token(token: &str) -> bool {
    matches!(
        token,
        "في" | "الى"
            | "الي"
            | "عن"
            | "على"
            | "اليوم"
            | "امس"
            | "غدا"
            | "هنا"
            | "هناك"
            | "بعد"
            | "قبل"
            | "خلال"
            | "عند"
            | "لدى"
    )
}

fn cue_gender(tokens: &[String], cue: &CueMatch) -> Option<SpeakerGender> {
    match cue.mode {
        CueMode::Perspective => None,
        CueMode::Standard => continuation_predicate_gender(tokens, cue),
    }
}

fn continuation_predicate_gender(tokens: &[String], cue: &CueMatch) -> Option<SpeakerGender> {
    let token = &tokens[cue.start];
    if feminine_cue_token(token) {
        Some(SpeakerGender::Feminine)
    } else if masculine_cue_token(token) {
        Some(SpeakerGender::Masculine)
    } else {
        None
    }
}

fn feminine_cue_token(token: &str) -> bool {
    let token = cue_lemma(token);
    matches_normalized_token(
        token,
        &[
            "قالت",
            "ذكرت",
            "اضافت",
            "اوضحت",
            "صرحت",
            "شددت",
            "اعتبرت",
            "اكدت",
            "نفت",
            "اتهمت",
            "دعت",
            "طالبت",
            "ناشدت",
            "حثت",
            "طلبت",
            "заявила",
            "сказала",
            "сообщила",
            "считала",
            "подчеркнула",
            "подтвердила",
            "отрицала",
        ],
    )
}

fn masculine_cue_token(token: &str) -> bool {
    let token = cue_lemma(token);
    matches_normalized_token(
        token,
        &[
            "قال",
            "يقول",
            "ذكر",
            "اضاف",
            "اوضح",
            "صرح",
            "شدد",
            "اعتبر",
            "اكد",
            "نفى",
            "اتهم",
            "دعا",
            "طالب",
            "ناشد",
            "حث",
            "طلب",
            "заявил",
            "сказал",
            "сообщил",
            "считает",
            "подчеркнул",
            "подтвердил",
            "отрицал",
        ],
    )
}

fn cue_lemma(token: &str) -> &str {
    token
        .strip_prefix('و')
        .or_else(|| token.strip_prefix('ف'))
        .unwrap_or(token)
}

fn matches_normalized_token(token: &str, forms: &[&str]) -> bool {
    forms.iter().any(|form| token == normalize_token(form))
}

fn content_intent_families(labels: &[String]) -> Vec<String> {
    let mut families = Vec::new();
    if labels.iter().any(|label| {
        matches!(
            label.as_str(),
            "action" | "demand" | "necessity" | "objective" | "priority" | "recommendation"
        )
    }) {
        families.push("actionable_request".to_string());
    }
    families
}

fn classify_content_labels(tokens: &[String]) -> Vec<String> {
    let mut labels = Vec::new();
    let forms: Vec<Vec<String>> = tokens.iter().map(|t| content_match_forms(t)).collect();
    for (label, cues) in CONTENT_CUES_NORMALIZED.iter() {
        let matched = if *label == "condition" {
            tokens.iter().any(|t| cue_matches_condition_token(t))
        } else {
            forms.iter().any(|f| cue_matches_forms(f, cues))
        };
        if matched {
            labels.push((*label).to_string());
        }
    }
    labels.sort();
    labels.dedup();
    labels
}

fn cue_matches_condition_token(token: &str) -> bool {
    let normalized = normalize_token(token);
    matches!(
        normalized.as_str(),
        "اذا" | "لو" | "حاله" | "если" | "при" | "when" | "if"
    ) || normalized.contains("услов")
}

fn cue_matches_forms(forms: &[String], cues: &[String]) -> bool {
    cues.iter()
        .any(|cue| forms.iter().any(|form| form.starts_with(cue.as_str())))
}

fn content_match_forms(token: &str) -> Vec<String> {
    let normalized = normalize_token(token);
    let mut forms = vec![normalized.clone()];
    let mut current = normalized;
    for _ in 0..2 {
        let stripped = current
            .strip_prefix('و')
            .or_else(|| current.strip_prefix('ف'))
            .or_else(|| current.strip_prefix('ب'))
            .or_else(|| current.strip_prefix('ل'))
            .or_else(|| current.strip_prefix('ك'));
        let Some(next) = stripped else {
            break;
        };
        forms.push(next.to_string());
        current = next.to_string();
    }
    let mut extra = Vec::new();
    for form in &forms {
        if let Some(stripped) = form.strip_prefix("ال") {
            extra.push(stripped.to_string());
        }
    }
    forms.extend(extra);
    forms.sort();
    forms.dedup();
    forms
}

fn phrase_keys_from_matches(mentions: &[PersonMention]) -> Vec<String> {
    let mut keys: Vec<String> = mentions.iter().map(|m| m.key.clone()).collect();
    keys.sort();
    keys.dedup();
    keys
}

fn overlap_count(left: &[String], right: &[String]) -> usize {
    let right_set: HashSet<&String> = right.iter().collect();
    left.iter().filter(|v| right_set.contains(*v)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invented_aliases() -> AliasIndex {
        AliasIndex::from_toml(
            r#"
[[phrase_group]]
id = "amira_haddad"
variants = ["أميرة حداد", "Амира Хаддад"]

[[phrase_group]]
id = "salim_darwish"
variants = ["سالم درويش", "Салим Дарвиш"]

[[phrase_group]]
id = "rana_yusuf"
variants = ["رنا يوسف", "Рана Юсуф"]

[[phrase_group]]
id = "layla_abd_alhamid"
variants = ["ليلى عبد الحميد", "ليلى عبدالحميد"]
"#,
        )
        .unwrap()
    }

    #[test]
    fn extracts_subject_speaker_and_mentioned_object_from_arabic_reporting_frame() {
        let aliases = invented_aliases();
        let sig = analyze_statement(
            "قالت أميرة حداد إن سالم درويش عطّل الخطة بسبب نقص الوقود.",
            &aliases,
        );
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.kind.as_str()),
            Some("indirect")
        );
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.cue.as_str()),
            Some("قالت")
        );
        assert!(sig.speaker_subjects.iter().any(|s| s == "pg:amira_haddad"));
        assert!(sig
            .mentioned_objects
            .iter()
            .any(|s| s == "pg:salim_darwish"));
        assert!(sig.content_labels.iter().any(|s| s == "reason"));
        assert!(sig.content_labels.iter().any(|s| s == "action"));
    }

    #[test]
    fn conservative_short_name_resolution_uses_local_full_name() {
        let aliases = invented_aliases();
        let sig = analyze_statement(
            "قالت أميرة حداد إن أميرة ستعطي الأولوية للإجلاء إذا فُتح الطريق.",
            &aliases,
        );
        assert!(sig.speaker_subjects.iter().any(|s| s == "pg:amira_haddad"));
        assert!(sig.content_labels.iter().any(|s| s == "priority"));
        assert!(sig.content_labels.iter().any(|s| s == "condition"));
    }

    #[test]
    fn reranker_prefers_subject_speaker_over_mentioned_object_role_reversal() {
        let query = parse_query_intent("ماذا قالت أميرة حداد عن سبب التأخير", &invented_aliases());
        let subject = StatementSignals::invented(
            "subject",
            4.0,
            vec!["pg:amira_haddad"],
            vec!["pg:salim_darwish"],
            vec!["reason"],
            Some(("قالت", "indirect")),
        );
        let object_only = StatementSignals::invented(
            "object",
            4.1,
            vec!["pg:salim_darwish"],
            vec!["pg:amira_haddad"],
            vec!["reason"],
            Some(("قال", "indirect")),
        );
        let order = rerank_statement_candidates(&[object_only, subject], &query);
        assert_eq!(order, vec!["subject".to_string(), "object".to_string()]);
    }

    #[test]
    fn same_speaker_different_subject_matter_prefers_matching_content() {
        let query = parse_query_intent(
            "تصريح رنا يوسف عن الاولوية وخطة العمل اذا تغيرت الظروف",
            &invented_aliases(),
        );
        let relevant = StatementSignals::invented(
            "relevant",
            4.0,
            vec!["pg:rana_yusuf"],
            vec![],
            vec!["priority", "action", "condition"],
            Some(("صرحت", "indirect")),
        );
        let off_topic = StatementSignals::invented(
            "off_topic",
            4.0,
            vec!["pg:rana_yusuf"],
            vec![],
            vec!["reporting"],
            Some(("قالت", "indirect")),
        );
        let order = rerank_statement_candidates(&[off_topic, relevant], &query);
        assert_eq!(order, vec!["relevant".to_string(), "off_topic".to_string()]);
    }

    #[test]
    fn reason_question_ranks_genuine_subject_answer_above_high_bm25_mentions() {
        let query = parse_query_intent(
            "по какой причине спросила Амира Хаддад о задержке эвакуации",
            &invented_aliases(),
        );
        let mention_swamp = StatementSignals::invented(
            "mention_swamp",
            19.0,
            vec!["pg:salim_darwish"],
            vec!["pg:amira_haddad"],
            vec!["question"],
            Some(("сказал", "indirect")),
        );
        let genuine_relevant = StatementSignals::invented(
            "genuine_relevant",
            3.2,
            vec!["pg:amira_haddad"],
            vec![],
            vec!["question", "reason"],
            Some(("сказала", "indirect")),
        );
        let genuine_off_intent = StatementSignals::invented(
            "genuine_off_intent",
            3.8,
            vec!["pg:amira_haddad"],
            vec![],
            vec!["question", "priority"],
            Some(("сказала", "indirect")),
        );
        let order = rerank_statement_candidates(
            &[mention_swamp, genuine_off_intent, genuine_relevant],
            &query,
        );
        assert_eq!(
            order,
            vec![
                "genuine_relevant".to_string(),
                "genuine_off_intent".to_string(),
                "mention_swamp".to_string()
            ]
        );
    }

    #[test]
    fn compound_query_tracks_speaker_and_russian_content_cues_separately() {
        let aliases = invented_aliases();
        let query = parse_query_intent(
            "что сказала Рана Юсуф о причинах задержки и условиях эвакуации",
            &aliases,
        );
        assert!(query.speaker_keys.iter().any(|s| s == "pg:rana_yusuf"));
        assert!(query.content_labels.iter().any(|s| s == "reason"));
        assert!(query.content_labels.iter().any(|s| s == "condition"));
    }

    #[test]
    fn conjunction_prefixed_arabic_reporting_cue_is_detected() {
        let aliases = invented_aliases();
        let sig = analyze_statement("وقالت أميرة حداد إن الأولوية الآن للإجلاء.", &aliases);
        assert!(sig.speaker_subjects.iter().any(|s| s == "pg:amira_haddad"));
        assert!(sig.attribution.is_some(), "{sig:?}");
    }

    #[test]
    fn curly_quotes_mark_direct_speech_without_colon_heuristic() {
        let aliases = invented_aliases();
        let sig = analyze_statement("قالت أميرة حداد “سنمنح الإجلاء أولوية قصوى”.", &aliases);
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.kind.as_str()),
            Some("direct")
        );
    }

    #[test]
    fn closing_curly_quotes_also_mark_direct_speech() {
        let aliases = invented_aliases();
        let sig = analyze_statement("قالت أميرة حداد ”سنمنح الإجلاء أولوية قصوى”.", &aliases);
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.kind.as_str()),
            Some("direct")
        );
    }

    #[test]
    fn colon_alone_does_not_mark_direct_speech() {
        let aliases = invented_aliases();
        let sig = analyze_statement("قالت أميرة حداد: سيتم الإجلاء عند فتح الطريق.", &aliases);
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.kind.as_str()),
            Some("indirect")
        );
    }

    #[test]
    fn prepositional_object_after_reporting_cue_is_not_treated_as_speaker() {
        let aliases = invented_aliases();
        let sig = analyze_statement("قالت عن سالم درويش أميرة حداد إن الخطة تأخرت.", &aliases);
        assert!(
            sig.speaker_subjects.iter().any(|s| s == "pg:amira_haddad"),
            "{sig:?}"
        );
        assert!(
            !sig.speaker_subjects.iter().any(|s| s == "pg:salim_darwish"),
            "{sig:?}"
        );
    }

    #[test]
    fn article_context_resolves_shortened_surname_in_later_paragraph() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        let first = analyze_statement_with_context(
            "قالت ليلى عبد الحميد إن الطريق مفتوح.",
            &aliases,
            &mut ctx,
        );
        let second = analyze_statement_with_context(
            "وأضافت عبد الحميد أن الأولوية للإجلاء.",
            &aliases,
            &mut ctx,
        );
        assert!(first
            .speaker_subjects
            .iter()
            .any(|s| s == "pg:layla_abd_alhamid"));
        assert!(
            second
                .speaker_subjects
                .iter()
                .any(|s| s == "pg:layla_abd_alhamid"),
            "{second:?}"
        );
    }

    #[test]
    fn query_question_cues_are_classified_for_arabic_and_russian() {
        let aliases = invented_aliases();
        let ar = parse_query_intent("ماذا قالت أميرة حداد عن سؤال الإجلاء", &aliases);
        let ru = parse_query_intent("что сказала Рана Юсуф по вопросу эвакуации", &aliases);
        assert!(ar.content_labels.iter().any(|s| s == "question"), "{ar:?}");
        assert!(ru.content_labels.iter().any(|s| s == "question"), "{ru:?}");
    }

    #[test]
    fn arabic_complementizer_an_is_not_treated_as_condition() {
        let aliases = invented_aliases();
        let sig = analyze_statement("قالت أميرة حداد أن سبب التأخير هو إغلاق الطريق.", &aliases);
        assert!(sig.content_labels.iter().any(|s| s == "reason"), "{sig:?}");
        assert!(
            !sig.content_labels.iter().any(|s| s == "condition"),
            "{sig:?}"
        );
    }

    #[test]
    fn perspective_frame_bilnisba_ila_attributes_grounded_speaker() {
        let aliases = invented_aliases();
        let sig = analyze_statement("بالنسبة إلى أميرة حداد فإن الأولوية للإجلاء.", &aliases);
        assert!(
            sig.speaker_subjects.iter().any(|s| s == "pg:amira_haddad"),
            "{sig:?}"
        );
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.cue.as_str()),
            Some("بالنسبة إلى")
        );
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.basis.as_str()),
            Some("explicit")
        );
    }

    #[test]
    fn perspective_frame_bilnisba_li_attributes_grounded_speaker() {
        let aliases = invented_aliases();
        let sig = analyze_statement("بالنسبة لأميرة حداد فإن الخطة ضرورية الآن.", &aliases);
        assert!(
            sig.speaker_subjects.iter().any(|s| s == "pg:amira_haddad"),
            "{sig:?}"
        );
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.cue.as_str()),
            Some("بالنسبة ل")
        );
    }

    #[test]
    fn perspective_frame_uses_contextual_surname_suffix_with_proposition_for_feminine_speaker() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        analyze_statement_with_context("قالت أميرة حداد إن الطريق مفتوح.", &aliases, &mut ctx);
        let sig = analyze_statement_with_context(
            "بالنسبة إلى حداد فإن الخطة ضرورية الآن.",
            &aliases,
            &mut ctx,
        );
        assert!(
            sig.speaker_subjects.iter().any(|s| s == "pg:amira_haddad"),
            "{sig:?}"
        );
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.cue.as_str()),
            Some("بالنسبة إلى")
        );
        assert_eq!(
            sig.attribution.as_ref().map(|a| a.basis.as_str()),
            Some("explicit")
        );
    }

    #[test]
    fn perspective_frame_uses_contextual_surname_suffix_with_proposition_for_masculine_speaker() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        analyze_statement_with_context("قال سالم درويش إن الطريق مفتوح.", &aliases, &mut ctx);
        let sig = analyze_statement_with_context(
            "بالنسبة إلى درويش فإن الإجلاء يجب أن يبدأ اليوم.",
            &aliases,
            &mut ctx,
        );
        assert!(
            sig.speaker_subjects.iter().any(|s| s == "pg:salim_darwish"),
            "{sig:?}"
        );
        assert!(
            sig.content_labels.iter().any(|s| s == "necessity"),
            "{sig:?}"
        );
    }

    #[test]
    fn plain_object_prepositions_do_not_create_speaker_attribution() {
        let aliases = invented_aliases();
        let sig = analyze_statement("تحدث المبعوث إلى أميرة حداد عن الخطة اليوم.", &aliases);
        assert!(sig.speaker_subjects.is_empty(), "{sig:?}");
        assert!(sig.attribution.is_none(), "{sig:?}");
        assert!(
            sig.mentioned_objects.iter().any(|s| s == "pg:amira_haddad"),
            "{sig:?}"
        );
    }

    #[test]
    fn inherited_demand_continuation_requires_immediately_preceding_explicit_statement() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        let first =
            analyze_statement_with_context("قالت أميرة حداد إن الطريق مفتوح.", &aliases, &mut ctx);
        let second =
            analyze_statement_with_context("ودعت إلى فتح ممر آمن فوراً.", &aliases, &mut ctx);
        assert_eq!(
            first.attribution.as_ref().map(|a| a.basis.as_str()),
            Some("explicit")
        );
        assert!(
            second
                .speaker_subjects
                .iter()
                .any(|s| s == "pg:amira_haddad"),
            "{second:?}"
        );
        assert_eq!(
            second.attribution.as_ref().map(|a| a.basis.as_str()),
            Some("inherited")
        );
    }

    #[test]
    fn inherited_demand_continuation_stops_after_unrelated_material() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        analyze_statement_with_context("قالت أميرة حداد إن الطريق مفتوح.", &aliases, &mut ctx);
        analyze_statement_with_context("شهدت المدينة أمطاراً غزيرة مساءً.", &aliases, &mut ctx);
        let third =
            analyze_statement_with_context("ودعت إلى فتح ممر آمن فوراً.", &aliases, &mut ctx);
        assert!(third.speaker_subjects.is_empty(), "{third:?}");
        assert!(third.attribution.is_none(), "{third:?}");
    }

    #[test]
    fn inherited_demand_continuation_rejects_gender_mismatch() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        analyze_statement_with_context("قالت أميرة حداد إن الطريق مفتوح.", &aliases, &mut ctx);
        let second =
            analyze_statement_with_context("ودعا إلى فتح ممر آمن فوراً.", &aliases, &mut ctx);
        assert!(second.speaker_subjects.is_empty(), "{second:?}");
        assert!(second.attribution.is_none(), "{second:?}");
    }

    #[test]
    fn inherited_continuation_requires_omitted_subject_not_new_common_noun_subject() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        analyze_statement_with_context("قالت أميرة حداد إن الطريق مفتوح.", &aliases, &mut ctx);
        let second = analyze_statement_with_context(
            "وشدد المدير على ضرورة فتح ممر آمن فوراً.",
            &aliases,
            &mut ctx,
        );
        assert!(second.speaker_subjects.is_empty(), "{second:?}");
        assert!(second.attribution.is_none(), "{second:?}");
        assert!(
            second.content_labels.iter().any(|s| s == "necessity"),
            "{second:?}"
        );
    }

    #[test]
    fn article_context_resolves_joined_compound_surname_from_grounded_alias_variants() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        analyze_statement_with_context("قالت ليلى عبد الحميد إن الطريق مفتوح.", &aliases, &mut ctx);
        let second = analyze_statement_with_context(
            "وأضافت عبدالحميد أن الأولوية للإجلاء.",
            &aliases,
            &mut ctx,
        );
        assert!(
            second
                .speaker_subjects
                .iter()
                .any(|s| s == "pg:layla_abd_alhamid"),
            "{second:?}"
        );
    }

    #[test]
    fn demand_query_prefers_matching_attributed_answer_over_name_heavy_filler() {
        let query = parse_query_intent("ما الذي طالبت به أميرة حداد", &invented_aliases());
        assert!(
            query.content_labels.iter().any(|s| s == "demand"),
            "{query:?}"
        );
        let filler = StatementSignals::invented(
            "filler",
            20.0,
            vec!["pg:salim_darwish"],
            vec!["pg:amira_haddad"],
            vec!["reporting"],
            Some(("قال", "indirect")),
        );
        let off_intent = StatementSignals::invented(
            "off_intent",
            4.0,
            vec!["pg:amira_haddad"],
            vec![],
            vec!["reason"],
            Some(("قالت", "indirect")),
        );
        let relevant = StatementSignals::invented(
            "relevant",
            3.0,
            vec!["pg:amira_haddad"],
            vec![],
            vec!["demand", "necessity"],
            Some(("دعت", "indirect")),
        );
        let order = rerank_statement_candidates(&[filler, off_intent, relevant], &query);
        assert_eq!(
            order,
            vec![
                "relevant".to_string(),
                "off_intent".to_string(),
                "filler".to_string()
            ]
        );
    }

    #[test]
    fn compound_speaker_query_tracks_distinct_subjects_and_necessity_without_name_repetition() {
        let query = parse_query_intent(
            "ماذا قالت أميرة حداد ورنا يوسف عن ضرورة الإجلاء",
            &invented_aliases(),
        );
        assert!(
            query.speaker_keys.iter().any(|s| s == "pg:amira_haddad"),
            "{query:?}"
        );
        assert!(
            query.speaker_keys.iter().any(|s| s == "pg:rana_yusuf"),
            "{query:?}"
        );
        assert!(
            query.content_labels.iter().any(|s| s == "necessity"),
            "{query:?}"
        );
    }

    #[test]
    fn demand_label_does_not_overmatch_unrelated_prefix_words() {
        let query = parse_query_intent(
            "ماذا قالت أميرة حداد عن المتطلبات الفنية",
            &invented_aliases(),
        );
        assert!(
            !query.content_labels.iter().any(|s| s == "demand"),
            "{query:?}"
        );
    }

    #[test]
    fn inherited_continuation_accepts_normalized_preposition_complements() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        analyze_statement_with_context("قالت أميرة حداد إن الوقت حان للتجديد.", &aliases, &mut ctx);
        let second = analyze_statement_with_context(
            "وشددت على ضرورة تجديد المقاعد فوراً.",
            &aliases,
            &mut ctx,
        );
        assert!(
            second
                .speaker_subjects
                .iter()
                .any(|s| s == "pg:amira_haddad"),
            "{second:?}"
        );
        assert_eq!(
            second.attribution.as_ref().map(|a| a.basis.as_str()),
            Some("inherited")
        );
        assert!(
            second.content_labels.iter().any(|s| s == "necessity"),
            "{second:?}"
        );
    }

    #[test]
    fn inherited_continuation_rejects_unknown_new_feminine_subject() {
        let aliases = invented_aliases();
        let mut ctx = ArticleAliasContext::default();
        analyze_statement_with_context("قالت أميرة حداد إن الوقت حان للتجديد.", &aliases, &mut ctx);
        let second = analyze_statement_with_context(
            "وشددت المعلمة على ضرورة تجديد المقاعد فوراً.",
            &aliases,
            &mut ctx,
        );
        assert!(second.speaker_subjects.is_empty(), "{second:?}");
        assert!(second.attribution.is_none(), "{second:?}");
    }

    #[test]
    fn priority_query_and_requirement_statement_share_actionable_intent_family() {
        let aliases = invented_aliases();
        let query = parse_query_intent("ما أولويات أميرة حداد بشأن تجديد المقاعد", &aliases);
        let statement = analyze_statement("قالت أميرة حداد: يجب تجديد المقاعد فوراً.", &aliases);
        let slate = statement.retrieval_slate(&query);
        assert!(
            query.content_labels.iter().any(|s| s == "priority"),
            "{query:?}"
        );
        assert!(
            statement.content_labels.iter().any(|s| s == "necessity"),
            "{statement:?}"
        );
        assert_eq!(slate.tier, 3, "{slate:?}");
        assert_eq!(slate.content_matches, 0, "{slate:?}");
        assert!(slate.intent_family_matches > 0, "{slate:?}");
    }

    #[test]
    fn russian_task_query_is_classified_as_actionable_content() {
        let query = parse_query_intent(
            "какие задачи ставила Амира Хаддад по обновлению мест",
            &invented_aliases(),
        );
        assert!(
            query.content_labels.iter().any(|s| s == "action"),
            "{query:?}"
        );
    }
}
