import { useEffect, useEffectEvent, useRef, useState } from "react";
import { api } from "./api";
import { translate, type Language } from "./i18n";
import { Modal } from "./ProjectSidebar";

export type ChatGptOAuth = {
  url: string;
  value: string;
  mode: "browser" | "device";
};

export function chatGptOAuth(
  display: Record<string, unknown>,
): ChatGptOAuth | undefined {
  const { verification_uri: url, user_code: code } = display;
  if (typeof url !== "string") return;
  const link = URL.parse(url);
  if (link?.origin !== "https://auth.openai.com") return;
  if (link.pathname === "/codex/device" && typeof code === "string" && code) {
    return { url, value: code, mode: "device" };
  }
  const state = link.searchParams.get("state");
  if (link.pathname === "/oauth/authorize" && state) {
    return { url, value: state, mode: "browser" };
  }
}

export function ChatGptOAuthDialog({
  login,
  sessionId,
  language,
  onClose,
  onManual,
  onAuthenticated,
}: {
  login: ChatGptOAuth;
  sessionId: string;
  language: Language;
  onClose: () => void;
  onManual: () => void;
  onAuthenticated: () => void;
}) {
  const [error, setError] = useState(false);
  const authenticated = useEffectEvent(onAuthenticated);
  const cancelTimer = useRef<number>(undefined);
  useEffect(() => {
    window.clearTimeout(cancelTimer.current);
    const controller = new AbortController();
    let complete = false;
    let timer: number;
    async function poll() {
      try {
        const result = await api.oauth(
          sessionId,
          "openai-codex",
          "exchange",
          { mode: login.mode, value: login.value },
          controller.signal,
        );
        if (controller.signal.aborted) return;
        if (result.status === "authenticated") {
          complete = true;
          authenticated();
        } else if (result.status === "interaction") {
          timer = window.setTimeout(
            poll,
            login.mode === "browser" ? 750 : 2000,
          );
        } else {
          setError(true);
        }
      } catch {
        if (!controller.signal.aborted) setError(true);
      }
    }
    timer = window.setTimeout(poll, login.mode === "browser" ? 750 : 2000);
    return () => {
      controller.abort();
      window.clearTimeout(timer);
      if (!complete) {
        // Strict Mode immediately remounts effects in development.
        cancelTimer.current = window.setTimeout(() => {
          void api
            .oauth(sessionId, "openai-codex", "exchange", {
              mode: login.mode,
              value: login.value,
              cancel: true,
            })
            .catch(() => {});
        }, 0);
      }
    };
  }, [login, sessionId]);

  const t = (key: Parameters<typeof translate>[1]) => translate(language, key);
  return (
    <Modal title={t("oauthSignIn")} language={language} onClose={onClose}>
      <div className="project-form">
        <p className="dialog-description">
          {t(
            login.mode === "device"
              ? "oauthDeviceInstructions"
              : "oauthBrowserInstructions",
          )}
        </p>
        {login.mode === "device" && (
          <input
            aria-label={t("oauthDeviceCode")}
            value={login.value}
            readOnly
          />
        )}
        <p role={error ? "alert" : "status"}>
          {t(error ? "oauthAutomaticFailed" : "oauthWaiting")}
        </p>
        <div className="dialog-actions">
          <button type="button" onClick={onManual}>
            {t("oauthUseManual")}
          </button>
          <a href={login.url} target="_blank" rel="noopener noreferrer">
            {t("oauthOpenAuthorization")}
          </a>
        </div>
      </div>
    </Modal>
  );
}
