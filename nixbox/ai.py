"""Ask Claude Code or Codex for one structured answer.

Both run with the user's own login, but as a plain text model: no tools, no
settings or plugins of the user, an empty working folder. What they read
includes files from strangers (a README, a release), so an answer is only ever
data that the caller checks; it cannot do anything by itself.
"""

import base64
import json
import os
import re
import shutil
from dataclasses import dataclass
from pathlib import Path

NAMES = {"claude": "Claude", "codex": "Codex"}
EFFORTS = {"low": "Low", "medium": "Medium", "high": "High", "xhigh": "Extra high", "max": "Maximum"}
CLAUDE_MODELS = {"sonnet": "Sonnet", "opus": "Opus", "fable": "Fable", "haiku": "Haiku"}
TIMEOUT = 15 * 60


class AIError(Exception):
    pass


@dataclass(frozen=True)
class Choice:
    """Who writes, and how. An empty model or effort is picked automatically,
    and raised when the first answers do not work."""
    assistant: str
    model: str = ""
    effort: str = ""

    @property
    def name(self):
        return NAMES[self.assistant]


def models(assistant):
    """{model: (title, efforts it knows)}, best known first."""
    try:
        return _claude_models() if assistant == "claude" else _codex_models()
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return {}


def _claude_models():
    """The short names always run the newest model of their kind; the list that
    Claude Code keeps for its own menu tells which version that is."""
    newest = {}
    folder = Path(os.environ.get("CLAUDE_CONFIG_DIR") or Path.home() / ".claude") / "cache/model-catalog"
    try:
        catalog = max(folder.glob("*-cc.json"), key=lambda file: file.stat().st_mtime, default=None)
        for model in json.loads(catalog.read_text())["catalog"]["config"]["models"] if catalog else ():
            if (kind := model["id"].split("-")[1]) in CLAUDE_MODELS and model.get("section") == "main":
                newest.setdefault(kind, model["name"])
    except (OSError, ValueError, KeyError, TypeError, AttributeError, IndexError):
        pass  # another version of Claude Code; the names still work
    return {kind: (newest.get(kind, title), tuple(EFFORTS)) for kind, title in CLAUDE_MODELS.items()}


def _codex_models():
    """All that Codex offers this account. Those it leaves out of its own menu
    work too, except its internal ones; they come last."""
    file = Path(os.environ.get("CODEX_HOME") or Path.home() / ".codex") / "models_cache.json"
    listed = [model for model in json.loads(file.read_text())["models"] if not model["slug"].startswith("codex-")]
    return {model["slug"]: (re.sub(r"(?<=\d)-", " ", model.get("display_name") or model["slug"]),
                            tuple(level["effort"] for level in model["supported_reasoning_levels"] if level["effort"] in EFFORTS))
            for model in sorted(listed, key=lambda model: model.get("visibility") != "list")}


def efforts(assistant, model=""):
    known = models(assistant)
    return known[model][1] if model in known else tuple(EFFORTS)


def choice(saved, assistant=None, model=None, effort=None):
    """The Choice out of the saved one ({"assistant": ..., "claude": {...}}) and
    what was asked for now; None when nothing is installed."""
    there = available()
    assistant = assistant or saved.get("assistant")
    if assistant not in there:
        assistant = there[0] if there else None
    if not assistant:
        return None
    own = saved.get(assistant) or {}
    model = own.get("model", "") if model is None else model
    effort = own.get("effort", "") if effort is None else effort
    # A model can be gone since it was saved.
    model = model if model in models(assistant) else ""
    return Choice(assistant, model, effort if effort in efforts(assistant, model) else "")


def remember(saved, chosen):
    """`saved` with this choice, for the next time."""
    return {**saved, "assistant": chosen.assistant, chosen.assistant: {"model": chosen.model, "effort": chosen.effort}}


def available():
    return [name for name in NAMES if shutil.which(name)]


def environment():
    """Without the marks of a session this may have been started from."""
    return {name: value for name, value in os.environ.items() if name != "CLAUDECODE" and not name.startswith("CLAUDE_CODE_")}


def question(chosen, prompt, pictures=()):
    """What the command of `request` reads on stdin."""
    if chosen.assistant != "claude" or not pictures:
        return prompt
    content = [{"type": "image", "source": {"type": "base64", "media_type": f"image/{picture.suffix[1:]}",
                                            "data": base64.b64encode(picture.read_bytes()).decode()}} for picture in pictures]
    return json.dumps({"type": "user", "message": {"role": "user", "content": [*content, {"type": "text", "text": prompt}]}}) + "\n"


def request(chosen, system, schema, folder, hard=False, silent=False, pictures=()):
    """(command that reads the `question` on stdin, Reader of its output).

    `hard` raises what was left to choose, for when the usual did not manage.
    `silent` leaves out the summary of the thinking, which `claude --help` does
    not list and another version may not know."""
    if chosen.assistant == "claude":
        return ["claude", "-p", "--model", chosen.model or ("opus" if hard else "sonnet"),
                *(["--effort", chosen.effort] if chosen.effort else []), "--safe-mode", "--tools", "", "--strict-mcp-config",
                "--no-session-persistence", "--system-prompt", system, "--json-schema", json.dumps(schema),
                *([] if silent else ["--thinking-display", "summarized"]), *(["--input-format", "stream-json"] if pictures else []),
                "--output-format", "stream-json", "--verbose", "--include-partial-messages"], ClaudeReader()
    folder = Path(folder)
    (folder / "schema.json").write_text(json.dumps(schema))
    off = [word for name in ("shell_tool", "unified_exec", "plugins", "apps", "hooks", "skill_search", "multi_agent")
           for word in ("--disable", name)]
    return ["codex", "exec", "--json", "--ignore-user-config", "--ignore-rules", "--ephemeral", "--skip-git-repo-check",
            "--sandbox", "read-only", *(f"--image={picture}" for picture in pictures), *off, *(["--model", chosen.model] if chosen.model else []), "-c", "web_search=disabled",
            "-c", f"model_reasoning_effort={chosen.effort or ('xhigh' if hard else 'high')}", "-c", "model_reasoning_summary=detailed",
            "-c", f"developer_instructions={json.dumps(system)}",
            "--output-schema", str(folder / "schema.json"), "-"], CodexReader()


def readable(raw):
    """The JSON of an answer that is still being written, for people."""
    raw = re.sub(r'"?\s*[,}]?\s*(?:"\w*"?:?\s*"?)?$', "", raw)  # can still become a field name
    raw = re.match(r"(?:[^\\]|\\u[0-9a-fA-F]{4}|\\[^u])*", raw, re.S)[0]
    if raw == "{":
        return ""
    raw = re.sub(r'(?:^\{|"?,)\s*"(\w+)":\s*"?', r"\\n\1: ", raw)
    plain = {"n": "\n", "t": "\t", "r": "", "b": "", "f": ""}
    return re.sub(r"\\(u[0-9a-fA-F]{4}|.)", lambda found: chr(int(found[1][1:], 16)) if len(found[1]) == 5 else plain.get(found[1], found[1]), raw)


class Reader:
    """Follows the events of an assistant. `feed` gives [(part, new text)] to
    show, where part is "thinking" or "answer"; `result` the whole answer."""

    def __init__(self):
        self.raw, self.shown = "", ""
        self.answer, self.error = None, ""

    def feed(self, line):
        try:
            event = json.loads(line)
        except ValueError:
            return []
        return [(part, text) for part, text in self._read(event) if text] if isinstance(event, dict) else []

    def _more(self):
        """What became readable of the answer since the last time."""
        now, before = readable(self.raw), self.shown
        self.shown = now
        return now[len(before):]

    def result(self):
        if not isinstance(self.answer, dict):
            raise AIError(self.error[:600] or "no answer")
        return self.answer


class ClaudeReader(Reader):
    def _read(self, event):
        if event.get("type") == "result":
            self.answer = None if event.get("is_error") else event.get("structured_output")
            self.error = str(event.get("result") or "")
        if event.get("type") != "stream_event":
            return
        event = event["event"]
        delta = event.get("delta") or {}
        if event["type"] == "content_block_start":
            self.raw = self.shown = ""
            yield "thinking", "\n\n" if event["content_block"]["type"] != "tool_use" else ""
        elif delta.get("type") in ("thinking_delta", "text_delta"):
            yield "thinking", delta.get("thinking") or delta.get("text")
        elif delta.get("type") == "input_json_delta":
            self.raw += delta.get("partial_json") or ""
            yield "answer", self._more()


class CodexReader(Reader):
    """Codex tells what it thought in headlines, and its answer in one piece."""

    def _read(self, event):
        item = event.get("item") or {}
        if event.get("type") in ("error", "turn.failed"):
            self.error = str(event.get("message") or (event.get("error") or {}).get("message") or "")
        elif event.get("type") == "item.completed" and item.get("type") == "reasoning":
            yield "thinking", "\n" + item.get("text", "").replace("**", "")
        elif event.get("type") == "item.completed" and item.get("type") == "agent_message":
            try:
                self.answer = json.loads(item["text"])
            except ValueError:
                yield "thinking", "\n\n" + item["text"]
                return
            self.raw, self.shown = item["text"], ""
            yield "answer", self._more()
