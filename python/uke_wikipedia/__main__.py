"""Convert one saved Wikipedia HTML article to a UKE source Markdown file."""

import argparse
from pathlib import Path
from tempfile import NamedTemporaryFile

from .markdown import html_to_clean_markdown


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("html", type=Path)
    parser.add_argument("markdown", type=Path)
    parser.add_argument("--title", required=True)
    args = parser.parse_args()
    if args.html.resolve() == args.markdown.resolve() or args.markdown.suffix.lower() != ".md":
        parser.error("Choose a separate .md output file.")
    text = html_to_clean_markdown(args.html.read_text(encoding="utf-8-sig"), title=args.title)
    with NamedTemporaryFile(dir=args.markdown.parent, delete=False) as pending:
        path = Path(pending.name)
    try:
        path.write_text(text, encoding="utf-8")
        path.replace(args.markdown)
    finally:
        path.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
