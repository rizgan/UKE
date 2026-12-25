"""Shared passage judge for book evaluation and answer checks."""

JUDGE_CHARS = 2500
PROMPT = """You label passages for a retrieval benchmark of a scholarly book about the Yezidi religion.

Question: {question}

For each passage give one label:
2 = the passage itself states the answer or a substantial part of it, so a book could cite it for the answer;
1 = about the topic of the question but does not state its answer;
0 = not about the question.
Judge only by what the passage says; do not fill gaps with your own knowledge. A passage that only
mentions the words of the question without answering it is 1, not 2.

Passages:
{passages}

Reply with JSON only, one object per passage, in the same order:
[{{"id": "p1", "label": 0}}, ...]"""


def judge_prompt(question: str, texts: list[str]) -> str:
    passages = "\n\n".join(
        f"<passage id=\"p{i + 1}\">\n{text[:JUDGE_CHARS]}\n</passage>" for i, text in enumerate(texts)
    )
    return PROMPT.format(question=question, passages=passages)
