#!/usr/bin/env python3
"""Call MirGit MCP tools/resources or REST endpoints with a bearer token."""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.request
from typing import NoReturn

DEFAULT_URL = "http://127.0.0.1:18686"
TIMEOUT_SECS = 120


def die(message: str, code: int) -> NoReturn:
    print(message, file=sys.stderr)
    raise SystemExit(code)


def make_request(
    url: str,
    token: str,
    method: str = "POST",
    payload: object | None = None,
) -> tuple[int, str]:
    data = None
    headers = {"Authorization": f"Bearer {token}"}
    if payload is not None:
        data = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=TIMEOUT_SECS) as resp:
            body = resp.read().decode("utf-8", errors="replace")
            return resp.status, body
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace")
        detail = body.strip() or exc.reason
        die(f"HTTP {exc.code}: {detail}", 3)
    except urllib.error.URLError as exc:
        die(f"Request failed: {exc.reason}", 3)
    except TimeoutError:
        die(f"Request timed out after {TIMEOUT_SECS}s", 3)


def parse_json(text: str, context: str) -> object:
    try:
        return json.loads(text)
    except json.JSONDecodeError as exc:
        die(f"Invalid JSON from {context}: {exc}", 3)


def mcp_call(base_url: str, token: str, method: str, params: object) -> object:
    payload = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params}
    _, body = make_request(f"{base_url}/mcp", token, "POST", payload)
    resp = parse_json(body, "MCP")
    if not isinstance(resp, dict):
        die("Unexpected MCP response shape", 3)
    if "error" in resp:
        err = resp["error"]
        die(json.dumps(err, ensure_ascii=False, indent=2), 4)
    return resp.get("result", {})


def cmd_tools(base_url: str, token: str, _args: argparse.Namespace) -> int:
    result = mcp_call(base_url, token, "tools/list", {})
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


def cmd_call(base_url: str, token: str, args: argparse.Namespace) -> int:
    if args.args_file:
        try:
            with open(args.args_file, encoding="utf-8") as fh:
                tool_args = json.load(fh)
        except OSError as exc:
            die(f"Cannot read args file: {exc}", 2)
        except json.JSONDecodeError as exc:
            die(f"Invalid JSON in args file: {exc}", 2)
    else:
        try:
            tool_args = json.loads(args.arguments)
        except json.JSONDecodeError as exc:
            die(f"Invalid JSON arguments: {exc}", 2)
    if not isinstance(tool_args, dict):
        die("Tool arguments must be a JSON object", 2)
    result = mcp_call(
        base_url,
        token,
        "tools/call",
        {"name": args.tool, "arguments": tool_args},
    )
    if not isinstance(result, dict):
        die("Unexpected tools/call result", 3)
    if result.get("isError"):
        texts = [
            item.get("text", "")
            for item in result.get("content", [])
            if isinstance(item, dict) and item.get("type") == "text"
        ]
        die("\n".join(texts) or "Tool call failed", 4)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


def cmd_resource(base_url: str, token: str, args: argparse.Namespace) -> int:
    result = mcp_call(
        base_url,
        token,
        "resources/read",
        {"uri": args.uri},
    )
    if not isinstance(result, dict):
        die("Unexpected resources/read result", 3)
    contents = result.get("contents", [])
    if isinstance(contents, list) and contents:
        text = contents[0].get("text")
        if isinstance(text, str):
            try:
                parsed = json.loads(text)
                print(json.dumps(parsed, ensure_ascii=False, indent=2))
                return 0
            except json.JSONDecodeError:
                pass
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


def cmd_api(base_url: str, token: str, args: argparse.Namespace) -> int:
    path = args.path if args.path.startswith("/") else f"/{args.path}"
    payload = None
    if args.body is not None:
        try:
            payload = json.loads(args.body)
        except json.JSONDecodeError as exc:
            die(f"Invalid JSON body: {exc}", 2)
    _, body = make_request(
        f"{base_url}{path}", token, args.method.upper(), payload
    )
    if not body.strip():
        return 0
    try:
        parsed = json.loads(body)
        print(json.dumps(parsed, ensure_ascii=False, indent=2))
    except json.JSONDecodeError:
        print(body)
    return 0


def build_parser() -> argparse.ArgumentParser:
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument(
        "--url",
        default=os.environ.get("MIRGIT_URL", DEFAULT_URL),
        help="MirGit base URL (default: $MIRGIT_URL or %(default)s)",
    )
    common.add_argument(
        "--token",
        default=os.environ.get("MIRGIT_TOKEN"),
        help="Access token (default: $MIRGIT_TOKEN)",
    )

    parser = argparse.ArgumentParser(
        prog="mirgit.py",
        description=(
            "Call MirGit MCP tools/resources or REST endpoints over HTTP.\n"
            "Set MIRGIT_URL and MIRGIT_TOKEN, or pass --url/--token."
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "Examples:\n"
            "  mirgit.py tools\n"
            "  mirgit.py call list_platforms\n"
            "  mirgit.py call list_repos '{\"platform_id\":\"p1\"}'\n"
            "  mirgit.py resource mirgit://settings\n"
            "  mirgit.py api GET /api/settings\n"
            "  mirgit.py api POST /api/mcp/token\n"
            "\nExit codes: 0 ok, 2 usage/config, 3 HTTP/network, 4 MCP/tool error."
        ),
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_tools = sub.add_parser("tools", parents=[common], help="List MCP tools")
    p_tools.set_defaults(handler=cmd_tools)

    p_call = sub.add_parser("call", parents=[common], help="Call an MCP tool")
    p_call.add_argument("tool", help="MCP tool name (snake_case)")
    p_call.add_argument(
        "arguments",
        nargs="?",
        default="{}",
        help="JSON object with tool arguments (default: {})",
    )
    p_call.add_argument(
        "--args-file",
        help="Read JSON arguments from a file instead of the positional argument",
    )
    p_call.set_defaults(handler=cmd_call)

    p_res = sub.add_parser("resource", parents=[common], help="Read an MCP resource")
    p_res.add_argument("uri", help="Resource URI, e.g. mirgit://settings")
    p_res.set_defaults(handler=cmd_resource)

    p_api = sub.add_parser("api", parents=[common], help="Call a REST endpoint")
    p_api.add_argument("method", help="HTTP method (GET, POST, PUT, DELETE)")
    p_api.add_argument("path", help="API path starting with /api (e.g. /api/settings)")
    p_api.add_argument("--body", help="JSON request body")
    p_api.set_defaults(handler=cmd_api)

    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    if not args.token:
        die(
            "Missing token: set MIRGIT_TOKEN or pass --token "
            "(generate it in MirGit settings → MCP service).",
            2,
        )
    base_url = args.url.rstrip("/")
    if not base_url:
        die("MIRGIT_URL must not be empty", 2)
    return args.handler(base_url, args.token, args)


if __name__ == "__main__":
    raise SystemExit(main())
