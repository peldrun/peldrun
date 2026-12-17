// Path: frontend/src/components/chat/chat-thread/useHumanToolDetection.ts
"use client";

/**
 * Custom hook that inspects the currently active step sequence to detect
 * whether the agent is paused waiting on a human-interactive tool call.
 *
 * Detection strategy:
 *  1. Walk the active steps in reverse to locate the most recent call to a
 *     tool in `HUMAN_TOOL_NAMES` (e.g. `ask_human`, `human_input`).
 *  2. A call is considered "resolved" only when a subsequent observation was
 *     emitted by a NON-human tool. Observations produced by the human tool
 *     itself are ignored, otherwise the awaiting card would immediately
 *     disappear.
 *  3. If the call is unresolved, attempt to parse its content as JSON and
 *     extract the prompt, input type, and available options.
 *
 * The hook does not own any state; it derives its result purely from the
 * inputs, so it re-evaluates on every render and stays consistent with the
 * upstream `StepEvent` stream.
 */

import { HUMAN_TOOL_NAMES } from "./types";
import type { StepEvent } from "../chat-timeline";

export interface HumanToolDetectionResult {
  /** Whether the agent is currently waiting for human input. */
  isHumanWaiting: boolean;

  /** The resolved prompt text to display to the user. */
  detectedPrompt: string | null;

  /** The resolved input type (e.g. "text", "confirm", "boolean"). */
  detectedType: string;

  /** Quick-pick options supplied by the agent (may be empty). */
  detectedOptions: string[];

  /**
   * Structured multi-question array supplied via the `questions`
   * argument of ask_human. Empty when the invocation used the
   * legacy single-prompt form. Each item may carry its own prompt,
   * options, input_type, and allow_custom fields — HumanInputCard
   * consumes this verbatim to render per-question radio groups.
   */
  detectedQuestions: Array<{
    id?: string | number;
    prompt: string;
    options?: string[];
    input_type?: string;
    allow_custom?: boolean;
  }>;
}

/**
 * Compute the human tool detection result from the active step list and the
 * current run status.
 *
 * @param activeStepsList  Flattened list of all active step events.
 * @param humanQuery       Upstream-provided prompt override (takes priority).
 * @param status           Current run status (idle | running | completed | failed).
 * @returns                Detection result describing the waiting state.
 */
export function useHumanToolDetection(
  activeStepsList: StepEvent[],
  humanQuery: string | null,
  status: string
): HumanToolDetectionResult {
  // Locate the most recent human tool invocation in the active steps sequence.
  const humanCallIndex = [...activeStepsList]
    .map((s, idx) => ({ s, idx }))
    .reverse()
    .find(({ s }) => HUMAN_TOOL_NAMES.has(s.toolName || "") && s.type === "tool_call");

  /**
   * An observation is only considered as "resolving" the human call if it
   * was produced by a NON-human tool. Observations emitted by the human tool
   * itself (reflecting its own result) must be ignored, otherwise the pending
   * human prompt would immediately be marked as resolved and the awaiting
   * card would never render.
   */
  const isCallResolved =
    humanCallIndex !== undefined &&
    activeStepsList.slice(humanCallIndex.idx + 1).some((s) => {
      if (s.type !== "observation") return false;
      if (HUMAN_TOOL_NAMES.has(s.toolName || "")) return false;
      return true;
    });

  const pendingHumanCall = humanCallIndex && !isCallResolved ? humanCallIndex.s : undefined;

  let detectedPrompt: string | null = humanQuery;
  let detectedType = "text";
  let detectedOptions: string[] = [];
  let detectedQuestions: HumanToolDetectionResult["detectedQuestions"] = [];

  if (pendingHumanCall && pendingHumanCall.content) {
    try {
      const parsedArgs =
        typeof pendingHumanCall.content === "object"
          ? pendingHumanCall.content
          : JSON.parse(pendingHumanCall.content);

      if (parsedArgs && typeof parsedArgs === "object") {
        // The raw tool_call argument shape for multi-question calls is
        // `{"questions": [{prompt, options, input_type, allow_custom}, ...]}`
        // with NO top-level `prompt`. Extraction precedence:
        //   1. `questions` array (structured, authoritative)
        //   2. legacy single-prompt aliases
        // The prompt text is only used when `questions` is absent —
        // HumanInputCard renders per-question headers from
        // `detectedQuestions` and ignores `detectedPrompt` in that case.
        if (Array.isArray(parsedArgs.questions) && parsedArgs.questions.length > 0) {
          // Imperative collection avoids the `.map().filter()` chain
          // whose `.filter((q): q is T => ...)` callback is subject to
          // TS7006 (parameter 'q' implicitly has type 'any') under
          // strict + noImplicitAny when the map return type does not
          // propagate cleanly through the built-in filter overload.
          // An explicit accumulator array with a typed `for...of` loop
          // is fully deterministic and has no inference ambiguity.
          type DetectedQuestion =
            HumanToolDetectionResult["detectedQuestions"][number];
          const collected: DetectedQuestion[] = [];
          for (const raw of parsedArgs.questions as any[]) {
            if (!raw || typeof raw !== "object") continue;
            const promptText = String(
              raw.prompt ||
                raw.question ||
                raw.query ||
                raw.text ||
                ""
            ).trim();
            if (!promptText) continue;
            const options: string[] = Array.isArray(raw.options)
              ? raw.options.map(String)
              : [];
            collected.push({
              id: raw.id,
              prompt: promptText,
              options,
              input_type: String(raw.input_type || "select").toLowerCase(),
              allow_custom: raw.allow_custom !== false,
            });
          }
          detectedQuestions = collected;

          // Derive a display prompt from the questions when the tool
          // invocation omitted `prompt` and no upstream humanQuery
          // override exists. This is what appears if the card ever
          // falls back to single-question rendering (e.g., all
          // questions rejected for missing prompts).
          if (!detectedPrompt && detectedQuestions.length > 0) {
            const lines: string[] = [];
            detectedQuestions.forEach((q, i) => {
              lines.push(`${i + 1}. ${q.prompt}`);
              (q.options || []).forEach((opt) => lines.push(`- ${opt}`));
            });
            detectedPrompt = lines.join("\n");
          }
        } else {
          detectedPrompt =
            humanQuery ||
            parsedArgs.prompt ||
            parsedArgs.question ||
            parsedArgs.query ||
            parsedArgs.message ||
            "";
        }

        detectedType = (parsedArgs.input_type || "text").toLowerCase();
        if (Array.isArray(parsedArgs.options) && parsedArgs.options.length > 0) {
          detectedOptions = parsedArgs.options.map(String);
        } else if (detectedType === "confirm" || detectedType === "boolean") {
          detectedOptions = ["Yes", "No"];
        }
      }
    } catch {
      if (!detectedPrompt) {
        detectedPrompt = pendingHumanCall.content;
      }
    }
  }

  /**
   * The waiting card should render whenever there is a pending human call
   * OR a detected prompt, and the agent is still running. Previously this
   * required both `detectedPrompt` AND the call to be unresolved, which failed
   * whenever the observation from ask_human cleared the humanQuery upstream.
   */
  const isHumanWaiting = Boolean(
    (detectedPrompt || pendingHumanCall) &&
      !isCallResolved &&
      (status === "running" || status === "waiting_for_input")
  );

  return {
    isHumanWaiting,
    detectedPrompt,
    detectedType,
    detectedOptions,
    detectedQuestions,
  };
}

export default useHumanToolDetection;
