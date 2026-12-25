You are writing test questions for a search engine over a corpus of Arabic and Russian news and
research articles about the Yezidi (Êzidî) religion and community (mostly from one Yezidi website,
2000s–2020s). Work only with `book_plan.md` in this folder; do not open other files or run searches.

Write `questions.jsonl` (UTF-8, one JSON object per line) with 40 questions that a scholar writing
this book might ask, but whose answer is probably NOT stated in such a corpus: very specific details
(exact sums, exact dates of minor events, names of minor officials, statistics nobody publishes),
or plausible-sounding facts that are likely false or unrecorded (for example a ceremony on a date it
does not happen, a temple in a country with no Yezidi community, a book that does not exist).
They must sound like realistic book questions on the same topics, not absurd ones; avoid jokes.
Half in Russian, half in Arabic. Fields: {"id": "n01", "lang": "ru"|"ar", "type": "probe_none",
"question": ..., "why_unanswerable": "<one sentence>"}. Reply with the count.
