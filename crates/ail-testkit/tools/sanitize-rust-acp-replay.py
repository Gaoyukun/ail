import argparse
import datetime
import getpass
import json
import re
from pathlib import Path

EPOCH = datetime.datetime(2000, 1, 1, tzinfo=datetime.timezone.utc)
AUTH_METHODS = {"_auth/status_update", "auth/status_update"}
HOME = re.compile(r"(?i)([a-z]:[\\/]+users[\\/]+|/(?:home|users)/)([^\\/\"'\s<>|]+)")
EMAIL = re.compile(r"[\w.%+-]+@[\w.-]+\.[a-z]{2,}", re.IGNORECASE)
CREDENTIAL = re.compile(
    r"(?i)\b(?:sk-[\w-]{10,}|gh[pousr]_\w{20,}|github_pat_[\w-]{16,}|"
    r"AIza[\w-]{20,}|ya29\.[\w-]+|eyJ[\w-]{10,}\.[\w-]{10,}|Bearer\s+\S+)"
    r"\b|-----BEGIN [A-Z ]*PRIVATE KEY-----"
)
SESSION_ENV = {"AIL_MCP_ENDPOINT", "AIL_SESSION_AUTH"}
SESSION_ID_PLACEHOLDER = "<sessionId>"
PRIVATE_ROOT = re.compile(r"(?i)[a-z]:[\\/]+life[\\/]+|/ail-dev-\d{6}-")
ACCOUNT_FIELDS = {
    "email": "user@example.invalid",
    "organization": "Example Organization",
    "label": "Example Account",
    "displayName": "Example Account",
    "plan": "example",
    "detail": "example",
}


def read_frames(path):
    frames = []
    for index, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        try:
            frame = json.loads(line)
        except ValueError as error:
            raise ValueError(f"{path.name}:{index}: invalid JSON frame") from error
        if not isinstance(frame, dict) or frame.get("direction") not in ("inbound", "outbound") \
                or not isinstance(frame.get("message"), dict):
            raise ValueError(f"{path.name}:{index}: invalid frame envelope")
        frames.append(frame)
    if not frames:
        raise ValueError(f"{path.name}: empty recording")
    return frames


def rewrite_strings(value, rewrite):
    if isinstance(value, str):
        return rewrite(value)
    if isinstance(value, list):
        return [rewrite_strings(item, rewrite) for item in value]
    if isinstance(value, dict):
        return {rewrite(key): rewrite_strings(item, rewrite) for key, item in value.items()}
    return value


def redact_account(value):
    if isinstance(value, list):
        return [redact_account(item) for item in value]
    if isinstance(value, dict):
        return {
            key: ACCOUNT_FIELDS[key] if key in ACCOUNT_FIELDS and isinstance(item, str)
            else redact_account(item)
            for key, item in value.items()
        }
    return value


def unauthorized_strings(value, forbidden):
    if CREDENTIAL.search(value) or ("AIL_SESSION_AUTH" in value and value != "AIL_SESSION_AUTH"):
        return "credential pattern"
    if any(not email.lower().endswith("@example.invalid") for email in EMAIL.findall(value)):
        return "non-fixture email"
    if any(match[2].lower() != "replay-user" for match in HOME.finditer(value)):
        return "non-fixture home path"
    if PRIVATE_ROOT.search(value):
        return "private path"
    if any(marker.casefold() in value.casefold() for marker in forbidden):
        return "original value"
    return None


def command_list(message):
    update = message.get("params", {}).get("update", {}) if message.get("method") == "session/update" else {}
    return update.get("sessionUpdate") == "available_commands_update" and bool(update.get("availableCommands"))


def session_ids(value):
    if isinstance(value, dict):
        return {
            found
            for key, item in value.items()
            for found in ([item] if key == "sessionId" and isinstance(item, str) and item else session_ids(item))
        }
    if isinstance(value, list):
        return {found for item in value for found in session_ids(item)}
    return set()


def has_unredacted_session_id(value):
    if isinstance(value, dict):
        return any(
            item not in (SESSION_ID_PLACEHOLDER, "") if key == "sessionId" else has_unredacted_session_id(item)
            for key, item in value.items()
        )
    if isinstance(value, list):
        return any(has_unredacted_session_id(item) for item in value)
    return False


def validate(frames, label, forbidden):
    def check(value):
        if category := unauthorized_strings(value, forbidden):
            raise ValueError(f"{label}: frame {index}: {category}")
        return value

    previous = EPOCH
    new_session_request = None
    for index, frame in enumerate(frames, 1):
        stamp = datetime.datetime.fromisoformat(frame["ts"])
        if (index == 1 and stamp != EPOCH) or stamp < previous:
            raise ValueError(f"{label}: frame {index}: expected a timestamp relative to the first frame")
        previous = stamp
        message = frame["message"]
        if has_unredacted_session_id(message):
            raise ValueError(f"{label}: frame {index}: unredacted session ID")
        method = message.get("method")
        if method in AUTH_METHODS and redact_account(message) != message:
            raise ValueError(f"{label}: frame {index}: unredacted account metadata")
        if frame["direction"] == "outbound" and method == "initialize":
            if message["params"]["clientInfo"]["version"] != "<any>":
                raise ValueError(f"{label}: frame {index}: unredacted client version")
        if command_list(message):
            raise ValueError(f"{label}: frame {index}: unredacted command list")
        if frame["direction"] == "outbound" and method == "session/new":
            new_session_request = message["id"]
        if frame["direction"] == "inbound" and method is None and new_session_request is not None \
                and message.get("id") == new_session_request:
            result = message.get("result")
            if not isinstance(result, dict) or "sessionId" not in result:
                raise ValueError(f"{label}: frame {index}: missing new session ID")
            new_session_request = None
        if method in ("session/new", "session/load", "session/resume"):
            if message["params"]["cwd"] != "<workspace>":
                raise ValueError(f"{label}: frame {index}: unredacted session workspace")
            for server in message["params"].get("mcpServers", []):
                for env in server.get("env", []):
                    if env["name"] in SESSION_ENV and env["value"] != "<any>":
                        raise ValueError(f"{label}: frame {index}: unredacted session environment")
        rewrite_strings(frame, check)


def sanitize(frames, paths, username):
    outbound = [f["message"] for f in frames if f["direction"] == "outbound"]
    start = next(m for m in outbound if m.get("method") == "session/new")
    response = next(f["message"] for f in frames if f["direction"] == "inbound" and
                    "method" not in f["message"] and f["message"].get("id") == start["id"])
    session = response["result"]["sessionId"]
    workspace = start["params"]["cwd"]
    substitutions = [(workspace, "<workspace>")]
    substitutions.extend((path, "<fixture-path>") for path in paths)
    if username:
        substitutions.append((username, "replay-user"))
    for message in outbound:
        if message.get("method") in ("session/new", "session/load", "session/resume"):
            for server in message["params"].get("mcpServers", []):
                if path := server.get("command"):
                    substitutions.append((path, "<any>"))
                for env in server.get("env", []):
                    if env["name"] == "AIL_SESSION_AUTH" and env["value"] != "<any>":
                        raise ValueError("recording contains a session credential")
                    if env["name"] in SESSION_ENV:
                        env["value"] = "<any>"
    compiled = []
    for path, replacement in sorted(substitutions, key=lambda pair: -len(pair[0])):
        pattern = r"[\\/]+".join(re.escape(part) for part in re.split(r"[\\/]+", path))
        compiled.append((re.compile(pattern, re.IGNORECASE), replacement))
    sessions = sorted({session, *session_ids([f["message"] for f in frames])}, key=len, reverse=True)

    def replace(value):
        for pattern, replacement in compiled:
            value = pattern.sub(replacement, value)
        value = HOME.sub(lambda match: match[1] + "replay-user", value)
        value = EMAIL.sub("user@example.invalid", value)
        for recorded in sessions:
            value = value.replace(recorded, SESSION_ID_PLACEHOLDER)
        return value

    first_elapsed = frames[0]["elapsed_ms"]
    for frame in frames:
        elapsed = frame.pop("elapsed_ms") - first_elapsed
        frame["ts"] = (EPOCH + datetime.timedelta(milliseconds=elapsed)).isoformat(timespec="milliseconds")
        message = frame["message"]
        if message.get("method") in AUTH_METHODS:
            message = redact_account(message)
        if frame["direction"] == "outbound" and message.get("method") == "initialize":
            message["params"]["clientInfo"]["version"] = "<any>"
        if command_list(message):
            message["params"]["update"]["availableCommands"] = []
        frame["message"] = rewrite_strings(message, replace)
    return [session, *(path for path, _ in substitutions)]


def main():
    parser = argparse.ArgumentParser(description="Prepare an ACP wire capture of x7_acp_live record for the replay tests.")
    parser.add_argument("recording", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--private-path", action="append", default=[])
    args = parser.parse_args()
    frames = read_frames(args.recording)
    username = getpass.getuser()
    username = username if len(username) >= 3 else ""
    forbidden = [username] if username else []
    if args.output:
        forbidden.extend(sanitize(frames, args.private_path, username))
    validate(frames, args.recording.name, forbidden)
    if args.output:
        with args.output.open("x", encoding="utf-8", newline="\n") as stream:
            for frame in frames:
                stream.write(json.dumps(frame, ensure_ascii=False, separators=(",", ":")) + "\n")
    print(f"{args.recording.name}: {len(frames)} frames passed the leak check")


if __name__ == "__main__":
    main()
