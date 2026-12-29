#!/usr/bin/env python3
import json
import sys
import unicodedata


def count_graphemes(text: str) -> int:
    # Approximate .NET StringInfo::ParseCombiningCharacters: skip combining marks.
    return sum(1 for ch in text if unicodedata.combining(ch) == 0)


def main() -> None:
    raw = sys.stdin.read()
    request = json.loads(raw)
    command = str(request.get("command", ""))
    text = str(request.get("input", ""))

    if not text:
        response = {
            "error": f"请输入文字，例如 /{command} Hello，或选中文字后通过面板选择此命令"
        }
    elif command == "upper":
        response = {"text": text.upper()}
    elif command == "lower":
        response = {"text": text.lower()}
    elif command == "length":
        response = {"text": str(count_graphemes(text))}
    else:
        response = {"error": "不支持的命令"}

    sys.stdout.write(json.dumps(response, ensure_ascii=False, separators=(",", ":")) + "\n")
    sys.stdout.flush()


if __name__ == "__main__":
    main()
