import React, { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { commands } from "@/bindings";
import "./EnhanceOverlay.css";

const AUTO_HIDE_MS = 3000;

type EnhancePayload = {
  text: string;
  mode: "transcription" | "selection";
  selection_len: number | null;
};

const EnhanceOverlay: React.FC = () => {
  const [text, setText] = useState("");
  const [isProcessing, setIsProcessing] = useState(false);
  const [isVisible, setIsVisible] = useState(false);
  const [mode, setMode] = useState<EnhancePayload["mode"]>("transcription");
  const [selectionLen, setSelectionLen] = useState<number | null>(null);
  const hideTimeout = useRef<ReturnType<typeof setTimeout> | null>(null);

  const hide = async () => {
    if (hideTimeout.current) {
      clearTimeout(hideTimeout.current);
      hideTimeout.current = null;
    }
    setIsVisible(false);
    const window = getCurrentWindow();
    await window.hide();
  };

  const scheduleHide = () => {
    if (hideTimeout.current) {
      clearTimeout(hideTimeout.current);
    }
    hideTimeout.current = setTimeout(() => {
      void hide();
    }, AUTO_HIDE_MS);
  };

  const handleEnhance = async () => {
    if (!text.trim() || isProcessing) return;
    setIsProcessing(true);
    try {
      const result = await commands.optimizeText(text);
      if (result.status === "ok") {
        setText(result.data);
      }
    } finally {
      setIsProcessing(false);
    }
  };

  const handlePaste = async () => {
    if (!text.trim()) {
      await hide();
      return;
    }
    const len = mode === "transcription" ? selectionLen : null;
    await commands.pasteOptimizedText(text, len);
    await hide();
  };

  useEffect(() => {
    const unlisten = listen<EnhancePayload>(
      "enhance-overlay-show",
      (event) => {
        const payload = event.payload;
        if (!payload?.text?.trim()) return;
        setText(payload.text);
        setMode(payload.mode || "transcription");
        setSelectionLen(
          typeof payload.selection_len === "number"
            ? payload.selection_len
            : null,
        );
        setIsVisible(true);
        setIsProcessing(false);
      scheduleHide();
      },
    );

    return () => {
      void unlisten.then((fn) => fn());
    };
  }, []);

  return (
    <div
      className={`enhance-root ${isVisible ? "is-visible" : ""}`}
      onMouseEnter={() => {
        if (hideTimeout.current) {
          clearTimeout(hideTimeout.current);
          hideTimeout.current = null;
        }
      }}
      onMouseLeave={scheduleHide}
    >
      <button
        type="button"
        className="enhance-dismiss"
        onClick={() => void hide()}
        title="Dismiss"
      >
        ×
      </button>
      <textarea
        className="enhance-textarea"
        value={text}
        onChange={(event) => setText(event.target.value)}
        onFocus={() => {
          if (hideTimeout.current) {
            clearTimeout(hideTimeout.current);
            hideTimeout.current = null;
          }
        }}
        onBlur={scheduleHide}
      />
      <div className="enhance-actions">
        <button
          type="button"
          className="enhance-action"
          onClick={handleEnhance}
          disabled={isProcessing}
        >
          {isProcessing ? <span className="enhance-spinner" /> : "Enhance"}
        </button>
        <button
          type="button"
          className="enhance-action primary"
          onClick={handlePaste}
        >
          Paste
        </button>
      </div>
    </div>
  );
};

export default EnhanceOverlay;
