"""Clean Wikipedia HTML → body-only Markdown with deterministic paragraph grouping.

Parse saved HTML with Beautiful Soup and the standard-library HTML parser.
"""

from __future__ import annotations

import html as html_lib
import re
import unicodedata
from typing import Iterable

from bs4 import BeautifulSoup, Comment, NavigableString, Tag

TARGET_MIN = 900
TARGET_MAX = 1400
HARD_LINE_MAX = 2000

REMOVE_SELECTORS = (
    "script",
    "style",
    "noscript",
    "link",
    "meta",
    "iframe",
    "svg",
    "math",
    "nav",
    "footer",
    ".navbox",
    ".navbox-styles",
    ".vertical-navbox",
    ".sidebar",
    ".sistersitebox",
    ".mbox-small",
    ".metadata",
    ".noprint",
    ".mw-editsection",
    ".mw-empty-elt",
    ".hatnote",
    ".shortdescription",
    "#toc",
    ".toc",
    ".mw-indicators",
    ".reference",
    "sup.reference",
    ".reflist",
    "ol.references",
    ".references",
    ".mw-references-wrap",
    ".citation-comment",
    ".printfooter",
    ".catlinks",
    "#catlinks",
    ".mw-authority-control",
    ".authority-control",
    ".portalbox",
    ".asbox",
    ".ambox",
    ".tmbox",
    ".cmbox",
    ".ombox",
    ".fmbox",
    ".dmbox",
    ".spoken-wikipedia",
)


def _norm_ws(s: str) -> str:
    s = html_lib.unescape(s)
    s = unicodedata.normalize("NFKC", s)
    s = s.replace("\xa0", " ").replace("\u2009", " ").replace("\u202f", " ")
    s = re.sub(r"[ \t]+", " ", s)
    return s.strip()


def _is_navboxish(tag: Tag) -> bool:
    classes = tag.get("class") or []
    joined = " ".join(classes).lower()
    if any(
        k in joined
        for k in (
            "navbox",
            "vertical-navbox",
            "navbox-inner",
            "sidebar",
            "sistersitebox",
            "portal",
            "metadata",
            "noprint",
            "authority-control",
        )
    ):
        return True
    role = (tag.get("role") or "").lower()
    if role in {"navigation", "complementary"}:
        return True
    return False


def _table_to_lines(table: Tag) -> list[str]:
    """One physical row → one line; cells joined with ' | ' (infobox-friendly)."""
    lines: list[str] = []
    for tr in table.find_all("tr"):
        cells: list[str] = []
        for cell in tr.find_all(["th", "td"], recursive=False):
            # nested tables flatten via get_text
            txt = _norm_ws(cell.get_text(" ", strip=True))
            if txt:
                cells.append(txt)
        if cells:
            lines.append(" | ".join(cells))
    return lines


_CELL_CONTROLS = {"navbar", "mw-editsection", "reference", "noprint"}


def _cell_text(cell: Tag, *, exclude_links: bool = False) -> str:
    excluded = {"script", "style"} | ({"a"} if exclude_links else set())
    parts = []
    for text in cell.find_all(string=True):
        if isinstance(text, Comment):
            continue
        for parent in text.parents:
            if parent is cell:
                parts.append(str(text))
                break
            if parent.name in excluded or _CELL_CONTROLS.intersection(parent.get("class", [])):
                break
    return _norm_ws(" ".join(parts))


def _rescued_tables(root: Tag) -> Iterable[list[str]]:
    """Extract data grids nested in presentation/navigation chrome before pruning it."""
    for table in root.find_all("table"):
        if table.find("table") or not any(
            _is_navboxish(tag) or tag.name == "nav" for tag in [table, *table.parents]
        ):
            continue
        rows = [tr.find_all(["th", "td"], recursive=False) for tr in table.find_all("tr")]
        header = next((i for i, cells in enumerate(rows)
                       if len(cells) >= 2 and all(c.name == "th" for c in cells)), None)
        if header is None:
            continue
        data = [cells for cells in rows[header + 1:] if len(cells) >= 2]
        if len(data) < 2:
            continue

        if not any(re.search(r"\w", _cell_text(c, exclude_links=True))
                   for cells in data for c in cells if c.name == "td"):
            continue
        caption = table.find("caption", recursive=False)
        if caption is None:
            wrapper = table.find_parent("table")
            if wrapper:
                caption = next((h for h in wrapper.select(".navbox-title, .sidebar-title")
                                if h.find_parent("table") is wrapper), None)
        block = [_cell_text(caption)] if caption else []
        block.extend(" | ".join(_cell_text(c) for c in cells) for cells in [rows[header], *data])
        yield block


def _iter_blocks(root: Tag) -> Iterable[str]:
    """Yield textual blocks in document order from cleaned article body."""
    skip_tags = {
        "script",
        "style",
        "noscript",
        "link",
        "meta",
        "iframe",
        "svg",
        "math",
        "nav",
        "footer",
    }

    def walk(node: Tag | NavigableString) -> Iterable[str]:
        if isinstance(node, NavigableString):
            return
        if not isinstance(node, Tag):
            return
        name = (node.name or "").lower()
        if name in skip_tags:
            return
        if _is_navboxish(node):
            return
        classes = " ".join(node.get("class") or []).lower()
        if "reflist" in classes or "references" in classes and name in {"div", "ol", "ul"}:
            return
        if name == "table":
            # Keep content tables / infoboxes; drop navbox tables already filtered.
            for line in _table_to_lines(node):
                yield line
            return
        if name in {"h1", "h2", "h3", "h4", "h5", "h6"}:
            txt = _norm_ws(node.get_text(" ", strip=True))
            if txt:
                level = int(name[1])
                yield ("#" * min(level, 4)) + " " + txt
            return
        if name == "p":
            txt = _norm_ws(node.get_text(" ", strip=True))
            if txt:
                yield txt
            return
        if name in {"li"}:
            txt = _norm_ws(node.get_text(" ", strip=True))
            if txt:
                yield "- " + txt
            return
        if name in {"ul", "ol", "dl", "blockquote", "pre", "div", "section", "article", "main", "span", "center"}:
            # Prefer walking children for structural containers; for leaf-ish text nodes
            # that have only text, emit once.
            child_tags = [c for c in node.children if isinstance(c, Tag)]
            if not child_tags:
                txt = _norm_ws(node.get_text(" ", strip=True))
                if txt:
                    yield txt
                return
            for child in node.children:
                yield from walk(child)
            return
        # default: recurse
        for child in node.children:
            yield from walk(child)

    yield from walk(root)


def _split_pathological(line: str) -> list[str]:
    if len(line) <= HARD_LINE_MAX:
        return [line]
    out: list[str] = []
    rest = line
    while len(rest) > HARD_LINE_MAX:
        cut = rest.rfind(" ", 0, HARD_LINE_MAX)
        if cut < HARD_LINE_MAX // 2:
            cut = HARD_LINE_MAX
        out.append(rest[:cut].rstrip())
        rest = rest[cut:].lstrip()
    if rest:
        out.append(rest)
    return out


def group_paragraphs(blocks: list[str], *, min_chars: int = TARGET_MIN, max_chars: int = TARGET_MAX) -> list[str]:
    """Deterministic packing of blocks into ~900–1400 char paragraphs."""
    flat: list[str] = []
    for b in blocks:
        b = _norm_ws(b)
        if not b:
            continue
        # Drop ultra-tiny citation leftovers / bare punctuation
        if len(b) < 2:
            continue
        flat.extend(_split_pathological(b))

    paras: list[str] = []
    buf: list[str] = []
    buf_len = 0

    def flush() -> None:
        nonlocal buf, buf_len
        if not buf:
            return
        paras.append("\n".join(buf).strip())
        buf = []
        buf_len = 0

    for line in flat:
        add = len(line) + (1 if buf else 0)
        if buf and buf_len + add > max_chars and buf_len >= min_chars:
            flush()
            add = len(line)
        if buf and buf_len + add > max_chars and buf_len < min_chars:
            # forced flush of undersized buffer before too-long append
            flush()
            add = len(line)
        buf.append(line)
        buf_len += add
        if buf_len >= min_chars and (
            line.startswith("#") or line.startswith("- ") or buf_len >= max_chars
        ):
            # soft boundary after heading/list once min reached, or hard max
            if buf_len >= max_chars or line.startswith("#"):
                flush()
    flush()
    return paras


def html_to_clean_markdown(html: str, *, title: str) -> str:
    soup = BeautifulSoup(html, "html.parser")
    article = soup.select_one(".mw-parser-output") or soup.body or soup
    tables = list(_rescued_tables(article))
    for sel in REMOVE_SELECTORS:
        for tag in soup.select(sel):
            tag.decompose()

    root = soup.select_one(".mw-parser-output") or soup.body or soup
    # Second pass: strip remaining navbox-like tables
    for table in list(root.find_all("table")):
        if _is_navboxish(table):
            table.decompose()

    blocks = list(_iter_blocks(root))
    # Filter reference-section headings and everything after if present as trailing junk
    filtered: list[str] = []
    stop_heads = {
        "references",
        "notes",
        "footnotes",
        "see also",
        "external links",
        "further reading",
        "bibliography",
        "sources",
        "citations",
        "navigation",
    }
    for b in blocks:
        head = re.sub(r"^#+\s*", "", b).strip().lower()
        if b.startswith("#") and head in stop_heads:
            break
        filtered.append(b)

    paras = group_paragraphs(filtered)
    for table in tables:
        paras.extend(group_paragraphs(table))
    body = "\n\n".join(paras).strip()
    title_clean = _norm_ws(title) or "Untitled"
    if body:
        return f"# {title_clean}\n\n{body}\n"
    return f"# {title_clean}\n"


def estimate_paragraph_count(md: str) -> int:
    return sum(1 for p in md.split("\n\n") if p.strip())
