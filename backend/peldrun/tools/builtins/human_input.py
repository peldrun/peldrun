"""
backend/peldrun/tools/builtins/human_input.py

PELDRUN Core Human Input & Interactive Dialogue Tool (ask_human).
Provides durable suspension for human approval, feedback loops, and questionnaires.
Hardened under PR 3 (Durable HITL & State Persistence):
- Uses RunStore as the primary persistence mechanism for HumanInputRequest.
- Assigns distinct request_id decoupled from job_id (job_id != request_id).
- Preserves in-memory Future for immediate single-process unblocking.
- Supports multi-question flows without request collisions.
- Enforces idempotent resolution.
"""

from __future__ import annotations

import asyncio
import inspect
import time
import uuid
from typing import Any, Dict, List, Optional
from pydantic import BaseModel, Field, model_validator

from peldrun.events.schema import EventType, PeldrunEvent
from peldrun.runtime.contract import HumanInputRequest, HumanInputStatus
from peldrun.runtime.store import get_run_store
from peldrun.tools.base import BaseTool, ToolResult


def _normalize_questions_payload(
    questions: Optional[List[Any]],
) -> List[Dict[str, Any]]:
    """
    Normalize a list of question items (dicts, Pydantic models, or strings)
    into a canonical list of dictionaries suitable for payload transport.
    """
    if not questions:
        return []

    normalized: List[Dict[str, Any]] = []
    for idx, item in enumerate(questions):
        if isinstance(item, dict):
            data = dict(item)
        elif hasattr(item, "model_dump"):
            data = item.model_dump()
        elif hasattr(item, "dict"):
            data = item.dict()
        else:
            data = {"prompt": str(item)}

        prompt_text = str(
            data.get("prompt")
            or data.get("question")
            or data.get("text")
            or data.get("query")
            or data.get("message")
            or ""
        ).strip()

        options_raw = data.get("options") or []
        if isinstance(options_raw, str):
            options_raw = [options_raw]
        options = [str(o).strip() for o in options_raw if str(o).strip()]

        input_type = str(data.get("input_type") or "text").lower()
        if input_type in ("confirm", "boolean") and not options:
            options = ["Yes", "No"]

        normalized.append(
            {
                "id": str(data.get("id") or f"q{idx + 1}"),
                "prompt": prompt_text,
                "options": options,
                "input_type": input_type,
                "allow_custom": bool(data.get("allow_custom", True)),
            }
        )

    return normalized


class HumanQuestionItem(BaseModel):
    """Schema for a single question inside a multi-question ask_human call."""

    id: Optional[str] = Field(
        default=None,
        description="Optional unique identifier for the question.",
    )
    prompt: str = Field(
        ...,
        description="The question text presented to the human operator.",
    )
    options: List[str] = Field(
        default_factory=list,
        description="Selectable choices for this specific question.",
    )
    input_type: str = Field(
        default="select",
        description="Interaction modality for this question: 'text', 'select', 'multiple_choice', or 'confirm'.",
    )
    allow_custom: bool = Field(
        default=True,
        description="Whether the operator may provide a custom text answer in addition to options.",
    )

    @model_validator(mode="before")
    @classmethod
    def reconcile_question_aliases(cls, data: Any) -> Any:
        if isinstance(data, dict):
            if "prompt" not in data or not data["prompt"]:
                for alias in ("question", "text", "query", "message"):
                    if alias in data and data[alias]:
                        data["prompt"] = str(data[alias])
                        break
            itype = str(data.get("input_type", "select")).lower()
            if itype in ("confirm", "boolean") and not data.get("options"):
                data["options"] = ["Yes", "No"]
        return data


class HumanInputRegistry:
    """Centralized manager bridging in-memory futures with durable RunStore requests."""

    _pending_requests: Dict[str, asyncio.Future[str]] = {}
    _request_payloads: Dict[str, Dict[str, Any]] = {}

    @classmethod
    def register_request(
        cls,
        request_id: str,
        payload: Dict[str, Any],
        human_request: Optional[HumanInputRequest] = None,
    ) -> asyncio.Future[str]:
        """Register an active request in memory and sync with persistent RunStore."""
        loop = asyncio.get_running_loop()
        future: asyncio.Future[str] = loop.create_future()
        cls._pending_requests[request_id] = future
        cls._request_payloads[request_id] = payload

        store = get_run_store()
        if human_request is not None:
            store._sync_save_human_request(human_request)

        return future

    @classmethod
    def get_pending_request(cls, request_id: str) -> Optional[Dict[str, Any]]:
        """Retrieve pending request from in-memory cache or durable storage."""
        if request_id in cls._request_payloads:
            return cls._request_payloads[request_id]

        store = get_run_store()
        stored = store._sync_get_human_request(request_id)
        if stored and stored.status == HumanInputStatus.PENDING:
            metadata = stored.metadata or {}
            return {
                "request_id": stored.request_id,
                "run_id": stored.run_id,
                "prompt": stored.question,
                "input_type": stored.input_type,
                "options": stored.options,
                "questions": metadata.get("questions", []),
            }
        return None

    @classmethod
    def resolve_request(cls, request_id: str, response: str) -> bool:
        """
        Atomically and idempotently resolve a human input request.
        Returns True if newly resolved, False if already resolved or invalid.
        """
        store = get_run_store()
        # 1. Atomic resolution in durable RunStore
        newly_resolved = store._sync_resolve_human_request(request_id, response)

        # 2. Unblock in-memory coroutine if active in this process
        future = cls._pending_requests.pop(request_id, None)
        cls._request_payloads.pop(request_id, None)
        if future and not future.done():
            future.set_result(response)
            return True

        return newly_resolved

    @classmethod
    def cancel_request(cls, request_id: str) -> None:
        """Cancel pending request in both memory and storage."""
        future = cls._pending_requests.pop(request_id, None)
        cls._request_payloads.pop(request_id, None)
        if future and not future.done():
            future.cancel()

        store = get_run_store()
        req = store._sync_get_human_request(request_id)
        if req and req.status == HumanInputStatus.PENDING:
            req.status = HumanInputStatus.CANCELLED
            store._sync_save_human_request(req)


class HumanInputArgs(BaseModel):
    """Pydantic schema defining arguments for HumanInputTool / ask_human."""

    prompt: str = Field(
        ...,
        description="The question or clarification needed from the human operator.",
    )
    input_type: str = Field(
        default="text",
        description="Interaction modality: 'text', 'confirm', 'select', or 'multiple_choice'.",
    )
    options: List[str] = Field(
        default_factory=list,
        description="List of choices/buttons for the operator to select from.",
    )
    questions: Optional[List[HumanQuestionItem]] = Field(
        default=None,
        description=(
            "Optional list of structured questions for multi-question forms. "
            "When provided, each item may define its own prompt, options, and input_type. "
            "Backward-compatible with single-prompt calls."
        ),
    )
    timeout_seconds: Optional[int] = Field(
        default=None,
        description=(
            "Maximum wait time in seconds for operator response. "
            "Omit to use the tool's configured default_timeout_seconds "
            "(600s unless overridden in settings)."
        ),
    )
    request_id: Optional[str] = Field(
        default=None,
        description="Optional pre-allocated unique request identifier.",
    )

    @model_validator(mode="before")
    @classmethod
    def reconcile_prompt_aliases(cls, data: Any) -> Any:
        if isinstance(data, dict):
            if "prompt" not in data or not data["prompt"]:
                for alias in ("query", "question", "text", "message"):
                    if alias in data and data[alias]:
                        data["prompt"] = str(data[alias])
                        break

            itype = str(data.get("input_type", "text")).lower()
            if itype in ("confirm", "boolean") and not data.get("options"):
                data["options"] = ["Yes", "No"]

            # Normalize questions if provided as list of strings or dicts
            qs = data.get("questions")
            if qs is not None and isinstance(qs, list):
                normalized_raw: List[Dict[str, Any]] = []
                for idx, item in enumerate(qs):
                    if isinstance(item, str):
                        normalized_raw.append(
                            {"prompt": item, "options": [], "input_type": "text"}
                        )
                    elif isinstance(item, dict):
                        item_copy = dict(item)
                        if not item_copy.get("prompt"):
                            for alias in ("question", "text", "query", "message"):
                                if item_copy.get(alias):
                                    item_copy["prompt"] = str(item_copy[alias])
                                    break
                        if not item_copy.get("prompt"):
                            item_copy["prompt"] = f"Question {idx + 1}"
                        normalized_raw.append(item_copy)
                    else:
                        normalized_raw.append(
                            {"prompt": str(item), "options": [], "input_type": "text"}
                        )
                data["questions"] = normalized_raw

                # Synthesize a backward-compatible prompt summary if prompt is empty
                if not data.get("prompt"):
                    parts: List[str] = []
                    for idx, q in enumerate(normalized_raw, 1):
                        qprompt = str(q.get("prompt", "")).strip()
                        parts.append(f"{idx}. {qprompt}")
                        opts = q.get("options") or []
                        for opt in opts:
                            parts.append(f"- {opt}")
                    data["prompt"] = "\n".join(parts).strip()
        return data


HumanInputParameters = HumanInputArgs


class HumanInputTool(BaseTool):
    """Tool that suspends agent execution until a response is received from the human user."""

    name: str = "ask_human"
    description: str = (
        "Pauses agent autonomy and asks the human operator for feedback, confirmation, or clarification. "
        "Supports a single text prompt, confirmation (Yes/No), selectable choices, or a structured list "
        "of multiple questions submitted together in one call. The execution waits until the user replies."
    )
    args_schema = HumanInputArgs

    def __init__(
        self,
        workspace_root: Optional[str] = None,
        emitter: Optional[Any] = None,
        settings: Optional[Dict[str, Any]] = None,
        **kwargs: Any,
    ) -> None:
        """
        Initialize the human input tool with optional settings (M7.9).

        Settings sources:
          * ``default_timeout_seconds`` — fallback timeout when the
            caller does not specify ``timeout_seconds`` (default 600).
          * ``max_prompt_chars`` — hard cap on the length of ``prompt``
            or each question prompt; longer prompts are rejected BEFORE
            registration to prevent an unbounded question from reaching the UI.
          * ``max_options`` — hard cap on ``len(options)`` per question;
            used to reject over-long multiple-choice lists early.
          * ``on_timeout`` — behavior when the wait times out:
            ``"error"`` (raise, default) or ``"return_empty"``
            (return a successful empty result with reason="timeout").
        """
        super().__init__(workspace_root=workspace_root)
        self.workspace_root = workspace_root
        self.emitter = emitter

        s: Dict[str, Any] = settings or {}

        def _as_int(value: Any, default: int) -> int:
            try:
                return int(value)
            except (TypeError, ValueError):
                return default

        self._settings_default_timeout: float = float(
            _as_int(s.get("default_timeout_seconds"), 600)
        )
        self._settings_max_prompt_chars: int = _as_int(
            s.get("max_prompt_chars"), 2000
        )
        self._settings_max_options: int = _as_int(s.get("max_options"), 10)
        ot = str(s.get("on_timeout", "error")).strip().lower()
        self._settings_on_timeout: str = (
            ot if ot in ("error", "return_empty") else "error"
        )

    @classmethod
    def get_pending_requests(cls) -> Dict[str, Any]:
        """Class method returning all pending human inquiry payloads for test inspection."""
        return dict(HumanInputRegistry._request_payloads)

    @classmethod
    def submit_human_response(cls, request_id: str, response: str) -> bool:
        """Class method to unblock and resolve a pending request."""
        return HumanInputRegistry.resolve_request(request_id, response)

    async def _arun(
        self,
        prompt: str,
        input_type: str = "text",
        options: Optional[List[str]] = None,
        questions: Optional[List[Any]] = None,
        timeout_seconds: Optional[int] = None,
        request_id: Optional[str] = None,
        **kwargs: Any,
    ) -> ToolResult:
        """
        Ask the human operator one or more questions and wait for the response.

        M7.9 enforcement (all checked BEFORE registering the request):
          * ``max_prompt_chars`` — reject over-long prompts or question prompts.
          * ``max_options`` — reject over-long option lists per question.
        The effective timeout is ``timeout_seconds`` if provided, else
        ``settings.default_timeout_seconds``.
        """
        opts = options or []
        normalized_questions = _normalize_questions_payload(questions)
        has_questions = len(normalized_questions) > 0

        # Defensive prompt synthesis.
        #
        # The Pydantic validator (HumanInputArgs.reconcile_prompt_aliases)
        # synthesizes ``prompt`` from ``questions`` when the model omits
        # it — but that only fires when arguments pass through the
        # schema validator. The Web adapter path (ask_human_adapter.py)
        # invokes ``tool.aexecute(prompt="", questions=[...])`` where
        # ``prompt`` is derived from top-level kwargs that are empty in
        # a questions-only call, and BaseTool.aexecute is not guaranteed
        # to re-validate. Without this block, ``payload["prompt"]`` in
        # the ASK_HUMAN event would be an empty string, the engine
        # would forward that verbatim to the frontend, and the user
        # would see a blank card with no question text.
        #
        # Synthesizing here guarantees every downstream consumer
        # (event payload, RunStore metadata, legacy UI renderers that
        # only read ``prompt``) gets a coherent human-readable text.
        if not prompt and has_questions:
            _synth_lines: List[str] = []
            for _idx, _q in enumerate(normalized_questions, 1):
                _synth_lines.append(f"{_idx}. {_q['prompt']}")
                for _opt in _q.get("options") or []:
                    _synth_lines.append(f"- {_opt}")
            prompt = "\n".join(_synth_lines).strip()

        # 1. Prompt length enforcement.
        if has_questions:
            for idx, q in enumerate(normalized_questions):
                qprompt = q["prompt"]
                if not qprompt:
                    return ToolResult(
                        output=(
                            f"Ask Human Error: question at index {idx} "
                            f"has an empty prompt."
                        ),
                        exit_code=1,
                        is_error=True,
                        metadata={
                            "error_code": "QUESTION_PROMPT_EMPTY",
                            "question_index": idx,
                        },
                    )
                if (
                    self._settings_max_prompt_chars > 0
                    and len(qprompt) > self._settings_max_prompt_chars
                ):
                    return ToolResult(
                        output=(
                            f"Ask Human Error: question prompt at index {idx} "
                            f"({len(qprompt)} chars) exceeds the configured "
                            f"limit of {self._settings_max_prompt_chars} chars."
                        ),
                        exit_code=1,
                        is_error=True,
                        metadata={
                            "error_code": "QUESTION_PROMPT_TOO_LONG",
                            "question_index": idx,
                            "prompt_chars": len(qprompt),
                            "limit": self._settings_max_prompt_chars,
                        },
                    )
        else:
            if (
                self._settings_max_prompt_chars > 0
                and len(prompt) > self._settings_max_prompt_chars
            ):
                return ToolResult(
                    output=(
                        f"Ask Human Error: prompt length "
                        f"({len(prompt)} chars) exceeds the configured "
                        f"limit of {self._settings_max_prompt_chars} chars."
                    ),
                    exit_code=1,
                    is_error=True,
                    metadata={
                        "error_code": "PROMPT_TOO_LONG",
                        "prompt_chars": len(prompt),
                        "limit": self._settings_max_prompt_chars,
                    },
                )

        # 2. Options count enforcement.
        if (
            self._settings_max_options > 0
            and len(opts) > self._settings_max_options
        ):
            return ToolResult(
                output=(
                    f"Ask Human Error: {len(opts)} options provided, "
                    f"exceeds the configured limit of "
                    f"{self._settings_max_options}."
                ),
                exit_code=1,
                is_error=True,
                metadata={
                    "error_code": "TOO_MANY_OPTIONS",
                    "options_count": len(opts),
                    "limit": self._settings_max_options,
                },
            )

        if has_questions and self._settings_max_options > 0:
            for idx, q in enumerate(normalized_questions):
                if len(q["options"]) > self._settings_max_options:
                    return ToolResult(
                        output=(
                            f"Ask Human Error: question at index {idx} has "
                            f"{len(q['options'])} options, exceeding the "
                            f"configured limit of {self._settings_max_options}."
                        ),
                        exit_code=1,
                        is_error=True,
                        metadata={
                            "error_code": "QUESTION_TOO_MANY_OPTIONS",
                            "question_index": idx,
                            "options_count": len(q["options"]),
                            "limit": self._settings_max_options,
                        },
                    )

        # 3. Resolve the effective timeout (explicit > settings default).
        req_id = request_id or f"req_{uuid.uuid4().hex[:12]}"
        timeout_val = float(
            timeout_seconds
            if timeout_seconds is not None
            else self._settings_default_timeout
        )

        # Derive parent run identifier
        parent_run_id = str(getattr(self.emitter, "run_id", "default_run"))

        payload: Dict[str, Any] = {
            "request_id": req_id,
            "run_id": parent_run_id,
            "prompt": prompt,
            "question": prompt,
            "input_type": input_type,
            "options": opts,
            "timeout_seconds": timeout_val,
        }
        if has_questions:
            payload["questions"] = normalized_questions

        # Build formal durable request specification
        human_req = HumanInputRequest(
            request_id=req_id,
            run_id=parent_run_id,
            question=prompt,
            input_type=input_type,
            options=opts,
            status=HumanInputStatus.PENDING,
            expires_at=time.time() + timeout_val,
            metadata=payload,
        )

        # 1. Register in memory and persist into RunStore
        future = HumanInputRegistry.register_request(
            request_id=req_id,
            payload=payload,
            human_request=human_req,
        )

        # 2. Dispatch event to active stream
        if self.emitter is not None:
            try:
                event_obj = PeldrunEvent(
                    type=EventType.ASK_HUMAN,
                    step=1,
                    run_id=parent_run_id,
                    payload=payload,
                )
                res = self.emitter.emit(event_obj)
                if inspect.isawaitable(res):
                    await res
            except Exception:
                try:
                    res = self.emitter.emit(EventType.ASK_HUMAN.value, data=payload)
                    if inspect.isawaitable(res):
                        await res
                except Exception:
                    pass

        # 3. Asynchronous wait with automatic timeout handling.
        try:
            response = await asyncio.wait_for(future, timeout=timeout_val)
            metadata: Dict[str, Any] = {
                "request_id": req_id,
                "approved": True,
                "input_type": input_type,
                "response": response,
            }
            if has_questions:
                metadata["questions"] = normalized_questions
            return ToolResult(
                output=response,
                exit_code=0,
                is_error=False,
                metadata=metadata,
            )
        except asyncio.TimeoutError:
            HumanInputRegistry.cancel_request(req_id)

            if self._settings_on_timeout == "return_empty":
                metadata: Dict[str, Any] = {
                    "request_id": req_id,
                    "input_type": input_type,
                    "response": "",
                    "reason": "timeout",
                    "timeout_seconds": timeout_val,
                }
                if has_questions:
                    metadata["questions"] = normalized_questions
                return ToolResult(
                    output="",
                    exit_code=0,
                    is_error=False,
                    metadata=metadata,
                )

            raise TimeoutError(
                f"Human input request '{req_id}' timed out after "
                f"{timeout_val} seconds."
            )
        except asyncio.CancelledError:
            HumanInputRegistry.cancel_request(req_id)
            raise


__all__ = [
    "HumanQuestionItem",
    "HumanInputArgs",
    "HumanInputParameters",
    "HumanInputRegistry",
    "HumanInputTool",
]
