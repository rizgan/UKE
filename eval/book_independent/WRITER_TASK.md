You are writing an independent test set for a search engine over an Arabic/Russian news and research
corpus about the Yezidi (Êzidî) religion. The test set will be used to measure search quality honestly,
so you must work ONLY with the files in this folder: `book_plan.md` and `articles/*.md`. Do not open
any other file or folder on this computer, and do not run any search tool.

Write two files in this folder, UTF-8, one JSON object per line:

1. `plan_questions.jsonl` — 30 questions a scholar writing the book in `book_plan.md` would ask,
   spread over all chapters. Write them WITHOUT looking at the articles. Mix: 15 in Russian,
   15 in Arabic (Modern Standard Arabic). Mix types: "fact", "who" (who said / who is), "summary"
   (needs several sources), "comparison". Fields: {"id": "p01", "lang": "ru"|"ar", "type": ..., "question": ...}

2. `article_questions.jsonl` — open the articles, pick about 30 that contain something a book on the
   Yezidi religion, history, society or recent persecution could use (skip articles that do not), and
   write ONE question per chosen article that the article answers. Rules:
   - Ask as a reader who never saw the article would ask: no quoting of rare exact phrases from it,
     use your own words (paraphrase), so that the question is not trivially matched word by word.
   - Mix languages: about half Russian, half Arabic, regardless of the article language.
   - The answer must be stated explicitly in the article.
   - Fields: {"id": "a01", "lang": ..., "type": ..., "question": ..., "archive_id": "<file name without .md>",
     "answer_quote": "<the exact span of the article text (copied character for character, 20-400
     characters) that states the answer>", "answer": "<short answer in the question's language>"}

Check `answer_quote` is copied exactly (it will be located by exact substring search). When done,
reply with the two counts.
