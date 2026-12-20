#!/usr/bin/env python3
"""Unit tests for .github/scripts/translate_issue.py."""

from __future__ import annotations

import io
import json
import os
import sys
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translate_issue  # noqa: E402


class FakeHttpResponse:
    def __init__(self, payload: dict | list) -> None:
        self._data = json.dumps(payload).encode("utf-8")

    def read(self) -> bytes:
        return self._data

    def __enter__(self) -> "FakeHttpResponse":
        return self

    def __exit__(self, _exc_type, _exc, _tb) -> None:
        return None


class LanguagePreFilterTests(unittest.TestCase):
    def test_skips_english_issues_and_templates(self) -> None:
        self.assertFalse(translate_issue.needs_translation_check("Not copying at all on macOS Tahoe 26.7.1"))
        self.assertFalse(translate_issue.needs_translation_check("Connection bug via tailscale"))
        self.assertFalse(
            translate_issue.needs_translation_check(
                'iOS Shortcuts: add a type-agnostic "Get Latest Item" action'
            )
        )
        self.assertFalse(
            translate_issue.needs_translation_check(
                "### Solution\n\n_No response_\n\n### Alternatives\n\n_No response_\n\n"
                "### How important is this improvement for you?\n\nWould be a major improvement"
            )
        )
        self.assertFalse(
            translate_issue.needs_translation_check(
                "<!-- crosspaste-issue-translator:issue -->\n中文内容已包含标记"
            )
        )
        self.assertFalse(
            translate_issue.needs_translation_check(
                "```shell\n中文日志只在代码块中不应触发\n```\nhttps://example.com"
            )
        )

    def test_detects_non_english_and_mixed_template_content(self) -> None:
        self.assertTrue(translate_issue.needs_translation_check("Mac 客戶端可以支援MacOS 13嗎？"))
        self.assertTrue(
            translate_issue.needs_translation_check(
                "### How frequently does the bug occur?\n\nSometimes\n\n### Description\n\n"
                "https://github.com/user-attachments/assets/abc\n如视频中所示,excel程序为WPS\n\n"
                "### Version\n\nV2.3.1"
            )
        )
        self.assertTrue(translate_issue.needs_translation_check("好"))
        self.assertTrue(translate_issue.needs_translation_check("クリップボードが同期されない"))
        self.assertTrue(translate_issue.needs_translation_check("클립보드 동기화 오류"))
        self.assertTrue(translate_issue.needs_translation_check("Ça ne marche pas sur macOS"))
        self.assertTrue(translate_issue.needs_translation_check("Funktioniert nicht"))
        self.assertTrue(translate_issue.needs_translation_check("Tidak bisa"))
        self.assertTrue(translate_issue.needs_translation_check("No funciona en Windows"))
        self.assertTrue(
            translate_issue.needs_translation_check(
                "### Description\n\nWenn ich Text in Chrome kopiere, erscheint er nicht in der Liste.\n\n"
                "### Version\n\n3.0.0"
            )
        )
        self.assertTrue(translate_issue.needs_translation_check("Tidak bisa copy paste di Windows 11"))


class CodeBlockAndSanitizationTests(unittest.TestCase):
    def test_extract_and_restore_preserves_blocks_and_avoids_collisions(self) -> None:
        body = (
            "先说一下 [[CROSSPASTE_CODE_BLOCK_0]] 字面量\n"
            "```rust\nfn main() {\n    println!(\"你好\");\n}\n```\n"
            "结束"
        )
        extracted = translate_issue.extract_fenced_code_blocks(body)
        self.assertEqual(len(extracted.blocks), 1)
        placeholder, raw = extracted.blocks[0]
        self.assertNotEqual(placeholder, "[[CROSSPASTE_CODE_BLOCK_0]]")
        self.assertIn(placeholder, extracted.text)
        self.assertIn("[[CROSSPASTE_CODE_BLOCK_0]]", extracted.text)
        self.assertIn('println!("你好")', raw)

        translated_with_placeholder = f"Mention [[CROSSPASTE_CODE_BLOCK_0]] literally\n{placeholder}\nDone"
        restored = translate_issue.restore_fenced_code_blocks(translated_with_placeholder, extracted.blocks)
        self.assertIn('```rust\nfn main() {\n    println!("你好");\n}\n```', restored)
        self.assertIn("[[CROSSPASTE_CODE_BLOCK_0]]", restored)

    def test_unclosed_fence_does_not_swallow_prose(self) -> None:
        body = "```shell\n中文描述但忘记闭合围栏"
        extracted = translate_issue.extract_fenced_code_blocks(body)
        self.assertEqual(extracted.blocks, [])
        self.assertEqual(extracted.text, body)
        self.assertTrue(translate_issue.needs_translation_check(body))

    def test_restore_appends_dropped_code_block(self) -> None:
        restored = translate_issue.restore_fenced_code_blocks(
            "Translated text only", [("[[CROSSPASTE_CODE_BLOCK_0]]", "```log\nstack\n```")]
        )
        self.assertIn("```log\nstack\n```", restored)

    def test_neutralize_mentions_protects_emails_code_and_urls(self) -> None:
        text = (
            "Thanks @guiyanakuang and `@already-code`, email a@b.com, "
            "pkg @actions/core, link [profile](https://example.com/@alice)"
        )
        sanitized = translate_issue.neutralize_mentions(text)
        self.assertIn("`@guiyanakuang`", sanitized)
        self.assertIn("`@already-code`", sanitized)
        self.assertNotIn("``@already-code``", sanitized)
        self.assertIn("a@b.com", sanitized)
        self.assertIn("@actions/core", sanitized)
        self.assertIn("[profile](https://example.com/@alice)", sanitized)


class LlmAndWorkflowIntegrationTests(unittest.TestCase):
    def _run_with_event(self, event_name: str, payload: dict, extra_env: dict[str, str] | None = None):
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as tf:
            json.dump(payload, tf)
            event_path = tf.name
        env = {
            "GITHUB_EVENT_NAME": event_name,
            "GITHUB_REPOSITORY": "CrossPaste/crosspaste-desktop",
            "GITHUB_EVENT_PATH": event_path,
            "GITHUB_TOKEN": "ghs_test",
            "TRANSLATE_API_KEY": "sk-test",
        }
        if extra_env:
            env.update(extra_env)
        try:
            with mock.patch.dict(os.environ, env, clear=True):
                return translate_issue.main()
        finally:
            os.unlink(event_path)

    def test_parse_llm_json_handles_fenced_output(self) -> None:
        parsed = translate_issue.parse_llm_json_content(
            '```json\n{"title_needs_translation": true, "translated_title": "Hello"}\n```'
        )
        self.assertTrue(parsed["title_needs_translation"])
        self.assertEqual(parsed["translated_title"], "Hello")

    def test_fallback_when_provider_rejects_response_format(self) -> None:
        calls: list[dict] = []

        def fake_urlopen(req, timeout=0):
            _ = timeout
            body = json.loads(req.data.decode("utf-8"))
            calls.append(body)
            if "response_format" in body:
                raise urllib.error.HTTPError(
                    req.full_url,
                    400,
                    "Bad Request",
                    hdrs=None,
                    fp=io.BytesIO(b'{"error": "response_format unsupported"}'),
                )
            return FakeHttpResponse(
                {
                    "choices": [
                        {
                            "message": {
                                "content": json.dumps(
                                    {
                                        "title_needs_translation": True,
                                        "translated_title": "Support macOS 13?",
                                        "body_needs_translation": False,
                                        "translated_body": None,
                                    }
                                )
                            }
                        }
                    ]
                }
            )

        with mock.patch("urllib.request.urlopen", side_effect=fake_urlopen):
            res = translate_issue.call_openai_compatible_api(
                api_key="test-key",
                base_url="https://example.invalid/v1",
                model="test-model",
                title="可以支持 macOS 13 吗？",
                body=None,
            )

        self.assertEqual(len(calls), 2)
        self.assertIn("response_format", calls[0])
        self.assertNotIn("response_format", calls[1])
        self.assertTrue(res.title_needs_translation)
        self.assertEqual(res.translated_title, "Support macOS 13?")
        self.assertFalse(res.body_needs_translation)

    def test_missing_api_key_exits_zero_on_issue_event_and_nonzero_on_dispatch(self) -> None:
        payload = {"action": "opened", "issue": {"number": 1, "title": "测试", "body": ""}}
        self.assertEqual(self._run_with_event("issues", payload, {"TRANSLATE_API_KEY": ""}), 0)
        self.assertEqual(
            self._run_with_event(
                "workflow_dispatch",
                payload,
                {"TRANSLATE_API_KEY": "", "INPUT_ISSUE_NUMBER": "1"},
            ),
            1,
        )

    def test_end_to_end_issue_opened_updates_title_and_posts_comment_once(self) -> None:
        title = "软件打开的情况下，excel表格复制粘贴只能粘贴一个单元格"
        body = "### Description\n\n如视频中所示 @guiyanakuang\n```shell\necho 中文日志\n```"
        event_payload = {
            "action": "opened",
            "issue": {
                "number": 5323,
                "user": {"login": "abchook", "type": "User"},
                "title": title,
                "body": body,
            },
        }
        github_calls: list[tuple[str, str, dict | None]] = []

        def fake_github_request(method: str, path: str, _token: str, payload=None):
            github_calls.append((method, path, payload))
            if method == "GET" and "/comments" in path:
                return []
            if method == "GET" and path.endswith("/issues/5323"):
                return {"number": 5323, "title": title, "body": body}
            return {"ok": True}

        llm_result = translate_issue.TranslationResult(
            title_needs_translation=True,
            translated_title="When the app is open, Excel copy-paste only pastes a single cell",
            body_needs_translation=True,
            translated_body="### Description\n\nAs shown in the video `@guiyanakuang`\n```shell\necho 中文日志\n```",
        )

        with (
            mock.patch.object(translate_issue, "call_openai_compatible_api", return_value=llm_result),
            mock.patch.object(translate_issue, "github_request", side_effect=fake_github_request),
        ):
            self.assertEqual(self._run_with_event("issues", event_payload), 0)

        self.assertEqual([c[0] for c in github_calls], ["GET", "GET", "PATCH", "POST"])
        self.assertEqual(
            github_calls[2][2],
            {"title": "When the app is open, Excel copy-paste only pastes a single cell"},
        )
        posted_body = github_calls[3][2]["body"]
        self.assertIn(translate_issue.ISSUE_TITLE_MARKER, posted_body)
        self.assertIn(translate_issue.ISSUE_BODY_MARKER, posted_body)
        self.assertIn(f"**Original title:** {title}", posted_body)
        self.assertIn("As shown in the video", posted_body)

    def test_skips_stale_title_overwrite_when_user_edited_title(self) -> None:
        event_payload = {
            "action": "opened",
            "issue": {
                "number": 5323,
                "user": {"login": "abchook", "type": "User"},
                "title": "旧中文标题",
                "body": "未修改的中文正文",
            },
        }
        github_calls: list[tuple[str, str, dict | None]] = []

        def fake_github_request(method: str, path: str, _token: str, payload=None):
            github_calls.append((method, path, payload))
            if method == "GET" and "/comments" in path:
                return []
            if method == "GET" and path.endswith("/issues/5323"):
                return {"number": 5323, "title": "User edited English title", "body": "未修改的中文正文"}
            return {"ok": True}

        llm_result = translate_issue.TranslationResult(
            title_needs_translation=True,
            translated_title="Stale translated title",
            body_needs_translation=True,
            translated_body="Unmodified Chinese body",
        )

        with (
            mock.patch.object(translate_issue, "call_openai_compatible_api", return_value=llm_result),
            mock.patch.object(translate_issue, "github_request", side_effect=fake_github_request),
        ):
            self.assertEqual(self._run_with_event("issues", event_payload), 0)

        self.assertEqual([c[0] for c in github_calls], ["GET", "GET", "POST"])
        posted_body = github_calls[2][2]["body"]
        self.assertNotIn(translate_issue.ISSUE_TITLE_MARKER, posted_body)
        self.assertIn(translate_issue.ISSUE_BODY_MARKER, posted_body)
        self.assertNotIn("Original title", posted_body)
        self.assertIn("Unmodified Chinese body", posted_body)

    def test_partial_title_translation_allows_subsequent_manual_body_translation(self) -> None:
        live_issue = {"number": 5323, "title": "旧中文标题", "body": "用户编辑后的新中文正文"}
        posted_comments: list[dict] = []

        def fake_github_request(method: str, path: str, _token: str, payload=None):
            if method == "GET" and "/comments" in path:
                return list(posted_comments)
            if method == "GET" and path.endswith("/issues/5323"):
                return dict(live_issue)
            if method == "PATCH" and path.endswith("/issues/5323"):
                live_issue["title"] = payload["title"]
            elif method == "POST" and "/comments" in path:
                posted_comments.append({"body": payload["body"]})
            return {"ok": True}

        first_event = {
            "action": "opened",
            "issue": {"number": 5323, "user": {"login": "abchook", "type": "User"}, "title": "旧中文标题", "body": "旧中文正文"},
        }
        first_llm = translate_issue.TranslationResult(True, "Translated English title", True, "Stale translated body")
        second_llm = translate_issue.TranslationResult(False, None, True, "Updated Chinese body translation")
        dispatch_env = {"INPUT_ISSUE_NUMBER": "5323", "INPUT_DRY_RUN": "false"}

        with mock.patch.object(translate_issue, "github_request", side_effect=fake_github_request):
            with mock.patch.object(translate_issue, "call_openai_compatible_api", return_value=first_llm):
                self.assertEqual(self._run_with_event("issues", first_event), 0)
            self.assertEqual(len(posted_comments), 1)
            self.assertIn(translate_issue.ISSUE_TITLE_MARKER, posted_comments[0]["body"])
            self.assertNotIn(translate_issue.ISSUE_BODY_MARKER, posted_comments[0]["body"])

            with mock.patch.object(translate_issue, "call_openai_compatible_api", return_value=second_llm) as mock_llm:
                self.assertEqual(self._run_with_event("workflow_dispatch", {}, dispatch_env), 0)
                mock_llm.assert_called_once()
            self.assertEqual(len(posted_comments), 2)
            self.assertIn(translate_issue.ISSUE_BODY_MARKER, posted_comments[1]["body"])

            with mock.patch.object(translate_issue, "call_openai_compatible_api", return_value=second_llm) as mock_llm:
                self.assertEqual(self._run_with_event("workflow_dispatch", {}, dispatch_env), 0)
                mock_llm.assert_not_called()

    def test_skips_reposting_when_source_comment_was_deleted(self) -> None:
        event_payload = {
            "action": "created",
            "issue": {"number": 5323},
            "comment": {
                "id": 98765,
                "user": {"login": "abchook", "type": "User"},
                "body": "不小心贴了敏感日志，已删除",
                "html_url": "https://github.com/CrossPaste/crosspaste-desktop/issues/5323#issuecomment-98765",
            },
        }
        github_calls: list[tuple[str, str]] = []

        def fake_github_request(method: str, path: str, _token: str, _payload=None):
            github_calls.append((method, path))
            if method == "GET" and "/issues/5323/comments" in path:
                return []
            if method == "GET" and path.endswith("/issues/comments/98765"):
                raise translate_issue.GitHubApiError(404, "Not Found")
            return {"ok": True}

        llm_result = translate_issue.TranslationResult(
            title_needs_translation=False,
            translated_title=None,
            body_needs_translation=True,
            translated_body="Accidentally pasted sensitive log, deleted",
        )

        with (
            mock.patch.object(translate_issue, "call_openai_compatible_api", return_value=llm_result),
            mock.patch.object(translate_issue, "github_request", side_effect=fake_github_request),
        ):
            self.assertEqual(self._run_with_event("issue_comment", event_payload), 0)

        self.assertEqual([c[0] for c in github_calls], ["GET", "GET"])

    def test_skips_when_marker_already_exists_on_rerun(self) -> None:
        event_payload = {
            "action": "opened",
            "issue": {
                "number": 5323,
                "user": {"login": "abchook", "type": "User"},
                "title": "中文标题",
                "body": "中文正文",
            },
        }
        github_calls: list[tuple[str, str]] = []

        def fake_github_request(method: str, path: str, _token: str, _payload=None):
            github_calls.append((method, path))
            if method == "GET" and "/comments" in path:
                return [{"body": f"{translate_issue.ISSUE_MARKER}\n> Automated English translation by bot."}]
            return {"ok": True}

        llm_result = translate_issue.TranslationResult(
            title_needs_translation=True,
            translated_title="Chinese title",
            body_needs_translation=True,
            translated_body="Chinese body",
        )

        with (
            mock.patch.object(translate_issue, "call_openai_compatible_api", return_value=llm_result) as mock_llm,
            mock.patch.object(translate_issue, "github_request", side_effect=fake_github_request),
        ):
            self.assertEqual(self._run_with_event("issues", event_payload), 0)

        mock_llm.assert_not_called()
        self.assertEqual(len(github_calls), 1)
        self.assertEqual(github_calls[0][0], "GET")


if __name__ == "__main__":
    unittest.main()
