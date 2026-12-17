// Path: frontend/src/components/chat/chat-thread/HumanInputCard.tsx
"use client";

/**
 * Human-in-the-loop suspension card.
 *
 * Renders the interactive dialog shown while the agent is paused waiting
 * for a human decision. Encapsulates the full submission flow:
 *
 *   idle       -> interactive card with options + free-text input
 *   sending    -> card animates away (letter-send effect)
 *   verifying  -> compact loader until the pending call resolves upstream
 *   success    -> green confirmation held briefly
 *   fading     -> confirmation fades out with a subtle scale-down
 *
 * The phase state machine lives inside this component so it naturally
 * resets whenever the card unmounts (i.e. when the agent proceeds).
 *
 * Supports both single-prompt mode (backward compatible) and structured
 * multi-question mode via the optional `detectedQuestions` prop or by
 * parsing a numbered multi-question `detectedPrompt`.
 */

import React, { useEffect, useMemo, useState } from "react";
import { Check } from "lucide-react";
import AIThinkingLoader from "@/components/AIThinkingLoader";
import {
  HumanSubmitPhase,
  SENDING_ANIMATION_MS,
  SUCCESS_HOLD_MS,
  FADING_DURATION_MS,
  VERIFY_FALLBACK_MS,
} from "./types";

export interface HumanQuestionItem {
  id?: string | number;
  prompt: string;
  options?: string[];
  input_type?: string;
  allow_custom?: boolean;
}

export interface HumanInputCardProps {
  /**
   * Whether the agent is currently waiting for human input. Used to
   * detect resolution of the pending call during the `verifying` phase.
   */
  isHumanWaiting: boolean;

  /** Prompt text the agent wants answered. */
  detectedPrompt: string;

  /** Optional quick-pick options supplied by the agent (single-question mode). */
  detectedOptions: string[];

  /** Optional structured list of questions for multi-question mode. */
  detectedQuestions?: HumanQuestionItem[];

  /** Controlled free-text answer value (used for single-question mode). */
  humanAnswer: string;

  /** Setter for the free-text answer value. */
  setHumanAnswer: (val: string) => void;

  /**
   * Upstream submission handler. Called exactly once when the user
   * confirms their response (either via an option button or the Send
   * button / Enter key).
   */
  onSendHumanAnswer: (customAnswer?: string) => void;
}

interface ParsedQuestion {
  id: number;
  title: string;
  options: string[];
  inputType: string;
  allowCustom: boolean;
}

/**
 * Parses either structured `detectedQuestions` or a numbered multi-question
 * `detectedPrompt` with optional dash-prefixed options.
 */
function parseQuestions(
  detectedPrompt: string,
  detectedOptions: string[],
  detectedQuestions?: HumanQuestionItem[]
): ParsedQuestion[] {
  if (detectedQuestions && detectedQuestions.length > 0) {
    return detectedQuestions.map((q, idx) => {
      const title = (q.prompt || "").trim() || `Question ${idx + 1}`;
      const options = Array.isArray(q.options)
        ? q.options.map((o) => String(o).trim()).filter(Boolean)
        : [];
      const inputType = (
        q.input_type || (options.length > 0 ? "select" : "text")
      ).toLowerCase();
      return {
        id: idx + 1,
        title: `${idx + 1}. ${title}`,
        options,
        inputType,
        allowCustom: q.allow_custom !== false,
      };
    });
  }

  const normalizedPrompt = (detectedPrompt || "").trim();
  if (!normalizedPrompt) {
    return [
      {
        id: 1,
        title: "Please provide your input to proceed.",
        options: detectedOptions || [],
        inputType: (detectedOptions || []).length > 0 ? "select" : "text",
        allowCustom: true,
      },
    ];
  }

  const lines = normalizedPrompt
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);

  const questions: ParsedQuestion[] = [];
  let currentQuestion: ParsedQuestion | null = null;
  let questionCounter = 0;

  const questionHeaderRegex = /^(\d+)\s*[\.\)\-:]\s*(.+)$/;
  const optionLineRegex = /^[-*•—]\s*(.+)$/;

  for (const line of lines) {
    const headerMatch = line.match(questionHeaderRegex);
    const optionMatch = line.match(optionLineRegex);

    if (headerMatch) {
      if (currentQuestion) {
        questions.push(currentQuestion);
      }
      questionCounter += 1;
      currentQuestion = {
        id: Number(headerMatch[1]) || questionCounter,
        title: `${questionCounter}. ${headerMatch[2].trim()}`,
        options: [],
        inputType: "text",
        allowCustom: true,
      };
    } else if (optionMatch && currentQuestion) {
      currentQuestion.options.push(optionMatch[1].trim());
      currentQuestion.inputType = "select";
    } else if (currentQuestion) {
      if (currentQuestion.options.length === 0 && !line.startsWith("-")) {
        currentQuestion.title = `${currentQuestion.title} ${line}`.trim();
      } else {
        currentQuestion.options.push(line);
        currentQuestion.inputType = "select";
      }
    }
  }

  if (currentQuestion) {
    questions.push(currentQuestion);
  }

  const hasStructuredMultiQuestions =
    questions.length > 1 && questions.some((q) => q.options.length > 0);

  if (hasStructuredMultiQuestions) {
    return questions;
  }

  return [
    {
      id: 1,
      title: normalizedPrompt,
      options: detectedOptions || [],
      inputType: (detectedOptions || []).length > 0 ? "select" : "text",
      allowCustom: true,
    },
  ];
}

export function HumanInputCard({
  isHumanWaiting,
  detectedPrompt,
  detectedOptions,
  detectedQuestions,
  humanAnswer,
  setHumanAnswer,
  onSendHumanAnswer,
}: HumanInputCardProps) {
  /**
   * Visual submission state machine for the human-in-the-loop card.
   * Drives the send -> verify -> success -> fade transition sequence.
   */
  const [humanSubmitPhase, setHumanSubmitPhase] =
    useState<HumanSubmitPhase>("idle");

  /**
   * Per-question selected option state for multi-question forms.
   * Indexed by question index.
   */
  const [selectedOptions, setSelectedOptions] = useState<
    Record<number, string>
  >({});

  /**
   * Per-question free-text answers for multi-question forms where a
   * question has no options.
   */
  const [questionTextAnswers, setQuestionTextAnswers] = useState<
    Record<number, string>
  >({});

  const parsedQuestions = useMemo(
    () => parseQuestions(detectedPrompt, detectedOptions, detectedQuestions),
    [detectedPrompt, detectedOptions, detectedQuestions]
  );

  const isMultiQuestion = parsedQuestions.length > 1;

  /**
   * Guarded submission handler. Prevents duplicate submissions while a
   * submission animation is already in progress, then forwards the answer
   * upstream and kicks off the visual transition to `sending`.
   */
  const handleHumanSubmit = (answer?: string) => {
    if (humanSubmitPhase !== "idle") return;

    let finalAnswer = answer;

    if (finalAnswer === undefined) {
      if (isMultiQuestion) {
        const lines: string[] = [];
        parsedQuestions.forEach((q, idx) => {
          const selected = selectedOptions[idx];
          const text = (questionTextAnswers[idx] || "").trim();
          const ans = selected || text;
          if (ans) {
            lines.push(`Q${idx + 1}: ${ans}`);
          }
        });
        const customPart = humanAnswer.trim();
        if (customPart) {
          lines.push(`Additional: ${customPart}`);
        }
        finalAnswer = lines.join("\n");
      } else {
        finalAnswer = humanAnswer.trim();
      }
    }

    if (!finalAnswer) return;

    setHumanSubmitPhase("sending");
    onSendHumanAnswer(finalAnswer);
  };

  // sending -> verifying: fly-away animation window
  useEffect(() => {
    if (humanSubmitPhase !== "sending") return;
    const t = setTimeout(() => {
      setHumanSubmitPhase((prev) =>
        prev === "sending" ? "verifying" : prev
      );
    }, SENDING_ANIMATION_MS);
    return () => clearTimeout(t);
  }, [humanSubmitPhase]);

  // verifying -> success: wait until the pending human call is resolved
  // upstream, falling back to a fixed delay if the resolution signal is lost.
  useEffect(() => {
    if (humanSubmitPhase !== "verifying") return;
    if (!isHumanWaiting) {
      setHumanSubmitPhase("success");
      return;
    }
    const t = setTimeout(() => {
      setHumanSubmitPhase((prev) =>
        prev === "verifying" ? "success" : prev
      );
    }, VERIFY_FALLBACK_MS);
    return () => clearTimeout(t);
  }, [humanSubmitPhase, isHumanWaiting]);

  // success -> fading: hold the green confirmation briefly
  useEffect(() => {
    if (humanSubmitPhase !== "success") return;
    const t = setTimeout(() => setHumanSubmitPhase("fading"), SUCCESS_HOLD_MS);
    return () => clearTimeout(t);
  }, [humanSubmitPhase]);

  // fading -> idle: collapse back to baseline after fade-out completes
  useEffect(() => {
    if (humanSubmitPhase !== "fading") return;
    const t = setTimeout(() => setHumanSubmitPhase("idle"), FADING_DURATION_MS);
    return () => clearTimeout(t);
  }, [humanSubmitPhase]);

  const canSubmit = useMemo(() => {
    if (isMultiQuestion) {
      return parsedQuestions.every((q, idx) => {
        const hasOption = Boolean(selectedOptions[idx]);
        const hasText = Boolean((questionTextAnswers[idx] || "").trim());
        if (q.options.length > 0) {
          return hasOption || hasText;
        }
        return hasText;
      });
    }
    return humanAnswer.trim().length > 0;
  }, [
    isMultiQuestion,
    parsedQuestions,
    selectedOptions,
    questionTextAnswers,
    humanAnswer,
  ]);

  /**
   * Idle / Sending shell:
   *  - During `idle`, this is the fully interactive card matching the survey layout.
   *  - During `sending`, the same DOM is kept while animating away.
   */
  if (humanSubmitPhase === "idle" || humanSubmitPhase === "sending") {
    return (
      <div
        dir="rtl"
        className={`p-5 sm:p-6 rounded-md bg-card/50  border border-zinc-200/80 dark:border-zinc-800 text-black text-xs space-y-4 shadow-sm origin-top-right ${
          humanSubmitPhase === "sending"
            ? "opacity-0 translate-x-[110px] -translate-y-[40px] scale-[0.8] rotate-[7deg] pointer-events-none transition-all duration-[500ms] ease-[cubic-bezier(0.34,1.2,0.64,1)]"
            : ""
        }`}
      >
        {parsedQuestions.map((question, qIdx) => {
          const isLastQuestion = qIdx === parsedQuestions.length - 1;

          return (
            <div key={`${question.id}-${qIdx}`} className="space-y-4">
              {/* Question Title */}
              <h3
                dir="auto"
                className="text-[15px] sm:text-base font-bold text-zinc-900 dark:text-zinc-100 leading-relaxed text-right"
              >
                {question.title}
              </h3>

              {/* Radio Options List */}
              {question.options.length > 0 && (
                <div className="flex flex-col items-start space-y-3.5">
                  {question.options.map((option) => {
                    const isSelected = isMultiQuestion
                      ? selectedOptions[qIdx] === option
                      : humanAnswer === option;

                    return (
                      <button
                        key={option}
                        type="button"
                        disabled={humanSubmitPhase !== "idle"}
                        onClick={() => {
                          if (humanSubmitPhase !== "idle") return;
                          if (isMultiQuestion) {
                            setSelectedOptions((prev) => ({
                              ...prev,
                              [qIdx]: option,
                            }));
                          } else {
                            setHumanAnswer(option);
                          }
                        }}
                        className="group flex items-center gap-3 py-0.5 px-1 rounded-lg transition-colors cursor-pointer disabled:opacity-60 disabled:cursor-not-allowed"
                      >
                        {/* Custom Radio Indicator */}
                        <span
                          className={`w-5 h-5 rounded-full flex items-center justify-center shrink-0 transition-all ${
                            isSelected
                              ? "bg-zinc-900 dark:bg-zinc-100 border-2 border-zinc-900 dark:border-zinc-100"
                              : "border-2 border-zinc-300 dark:border-zinc-700 group-hover:border-zinc-500"
                          }`}
                        >
                          {isSelected && (
                            <span className="w-2 h-2 rounded-full bg-white dark:bg-zinc-900" />
                          )}
                        </span>

                        {/* Option Label */}
                        <span
                          dir="auto"
                          className={`text-sm sm:text-[15px] text-right transition-colors ${
                            isSelected
                              ? "font-semibold text-zinc-900 dark:text-zinc-100"
                              : "font-normal text-zinc-700 dark:text-zinc-300 group-hover:text-zinc-900 dark:group-hover:text-zinc-100"
                          }`}
                        >
                          {option}
                        </span>
                      </button>
                    );
                  })}
                </div>
              )}

              {/* Per-question text input when a question has no options (multi mode) */}
              {question.options.length === 0 && isMultiQuestion && (
                <div className="flex items-center gap-3">
                  <span
                    className={`w-5 h-5 rounded-full flex items-center justify-center shrink-0 transition-all ${
                      (questionTextAnswers[qIdx] || "").trim().length > 0
                        ? "bg-zinc-900 dark:bg-zinc-100 border-2 border-zinc-900 dark:border-zinc-100"
                        : "border-2 border-zinc-300 dark:border-zinc-700"
                    }`}
                  >
                    {(questionTextAnswers[qIdx] || "").trim().length > 0 && (
                      <span className="w-2 h-2 rounded-full bg-white dark:bg-zinc-900" />
                    )}
                  </span>

                  <input
                    type="text"
                    dir="auto"
                    value={questionTextAnswers[qIdx] || ""}
                    onChange={(e) => {
                      const val = e.target.value;
                      setQuestionTextAnswers((prev) => ({
                        ...prev,
                        [qIdx]: val,
                      }));
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && canSubmit) {
                        handleHumanSubmit();
                      }
                    }}
                    placeholder="Type your answer here..."
                    disabled={humanSubmitPhase !== "idle"}
                    className="flex-1 bg-transparent border-0 border-b border-zinc-200 dark:border-zinc-800 focus:border-zinc-900 dark:focus:border-zinc-100 rounded-none px-0 py-1.5 text-sm sm:text-[15px] text-zinc-900 dark:text-zinc-100 placeholder:text-zinc-400 focus:outline-none focus:ring-0 transition-colors disabled:opacity-60"
                  />
                </div>
              )}

              {/* Divider between question blocks matching the screenshot */}
              {!isLastQuestion && (
                <div className="pt-4">
                  <div className="h-px w-full bg-zinc-100 dark:bg-zinc-800" />
                </div>
              )}
            </div>
          );
        })}

        {/* Seamless Custom Text Input for single-question mode */}
        {!isMultiQuestion && (
          <div className="pt-2">
            <div className="h-px w-full bg-zinc-100 dark:bg-zinc-800 mb-4" />
            <div className="flex items-center gap-3">
              <span
                className={`w-5 h-5 rounded-full flex items-center justify-center shrink-0 transition-all ${
                  humanAnswer.trim().length > 0
                    ? "bg-zinc-900 dark:bg-zinc-100 border-2 border-zinc-900 dark:border-zinc-100"
                    : "border-2 border-zinc-300 dark:border-zinc-700"
                }`}
              >
                {humanAnswer.trim().length > 0 && (
                  <span className="w-2 h-2 rounded-full bg-white dark:bg-zinc-900" />
                )}
              </span>

              <input
                type="text"
                dir="auto"
                value={humanAnswer}
                onChange={(e) => setHumanAnswer(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && canSubmit) {
                    handleHumanSubmit();
                  }
                }}
                placeholder="Type your answer here..."
                disabled={humanSubmitPhase !== "idle"}
                className="flex-1 bg-transparent border-0 border-b border-zinc-200 dark:border-zinc-800 focus:border-zinc-900 dark:focus:border-zinc-100 rounded-none px-0 py-1.5 text-sm sm:text-[15px] text-zinc-900 dark:text-zinc-100 placeholder:text-zinc-400 focus:outline-none focus:ring-0 transition-colors disabled:opacity-60"
              />
            </div>
          </div>
        )}

        {/* Full-width Black Pill Submit Button */}
        <div className="pt-4">
          <button
            type="button"
            onClick={() => handleHumanSubmit()}
            disabled={!canSubmit || humanSubmitPhase !== "idle"}
            className="w-full bg-zinc-950 dark:bg-zinc-100 text-white dark:text-zinc-950 hover:bg-zinc-800 dark:hover:bg-zinc-200 disabled:opacity-40 disabled:cursor-not-allowed rounded-full py-3.5 px-6 text-sm sm:text-[15px] font-bold transition-all active:scale-[0.99] shadow-sm cursor-pointer text-center"
          >
            Send Answers
          </button>
        </div>
      </div>
    );
  }

  if (humanSubmitPhase === "verifying") {
    return (
      <div className="p-3.5 rounded-md bg-gigbg border border-custom shadow-md flex items-center justify-center">
        <AIThinkingLoader
          message="Sending your response..."
          color="blue"
          speed={5}
          textAnimation="shimmer"
          showDots={false}
        />
      </div>
    );
  }

  // success | fading
  return (
    <div
      className={`p-3.5 rounded-md bg-emerald-500/5 border border-emerald-500/25 shadow-md flex items-center justify-center gap-2 transition-all duration-500 ease-out ${
        humanSubmitPhase === "fading"
          ? "opacity-0 scale-90"
          : "opacity-100 scale-100"
      }`}
    >
      <div className="w-6 h-6 rounded-full bg-emerald-500 flex items-center justify-center shadow-sm">
        <Check size={14} className="text-white" strokeWidth={3} />
      </div>
      <span className="text-xs font-medium text-emerald-600 dark:text-emerald-400">
        Response sent
      </span>
    </div>
  );
}

export default HumanInputCard;
