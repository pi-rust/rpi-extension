import { useEffect, useEffectEvent, useRef, useState } from "react";
import { api } from "./api";
import { translate, type Language } from "./i18n";
import { Modal } from "./ProjectSidebar";

const devicePages: Readonly<Record<string, string>> = {
  "openai-codex": "https://auth.openai.com/codex/device",
  "github-copilot": "https://github.com/login/device",
  "opencode-go": "https://opencode.ai",
};

const names: Readonly<Record<string, string>> = {
  "openai-codex": "ChatGPT",
  "github-copilot": "GitHub Copilot",
  "opencode-go": "OpenCode Go",
};

export type OAuthApproval = {
  provider: string;
  url: string;
  value: string;
  mode: "browser" | "device";
};

export function parseAuthorizationUrl(value: unknown): URL | undefined {
  if (typeof value !== "string") return;
  try {
    const url = new URL(value);
    if (url.protocol === "https:" && !url.username && !url.password) return url;
  } catch {
    return;
  }
}

export function oauthApproval(
  provider: string,
  display: Record<string, unknown>,
): OAuthApproval | undefined {
  const { verification_uri: url, user_code: code } = display;
  if (typeof url !== "string") return;
  const link = parseAuthorizationUrl(url);
  if (!link) return;
  const devicePage =
    provider === "opencode-go" ? link.origin : link.origin + link.pathname;
  if (
    devicePage === devicePages[provider] &&
    typeof code === "string" &&
    code
  ) {
    return { provider, url, value: code, mode: "device" };
  }
  const state = link.searchParams.get("state");
  if (
    provider === "openai-codex" &&
    link.origin === "https://auth.openai.com" &&
    link.pathname === "/oauth/authorize" &&
    state
  ) {
    return { provider, url, value: state, mode: "browser" };
  }
}

export function OAuthApprovalDialog({
  login,
  sessionId,
  language,
  onClose,
  onManual,
  onAuthenticated,
}: {
  login: OAuthApproval;
  sessionId: string;
  language: Language;
  onClose: () => void;
  onManual?: () => void;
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
          login.provider,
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
            .oauth(sessionId, login.provider, "exchange", {
              mode: login.mode,
              value: login.value,
              cancel: true,
            })
            .catch(() => {});
        }, 0);
      }
    };
  }, [login, sessionId]);

  const t = (key: Parameters<typeof translate>[1]) =>
    translate(language, key, {
      provider: names[login.provider] ?? login.provider,
    });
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
          {t(
            error
              ? onManual
                ? "oauthAutomaticFailed"
                : "oauthApprovalEnded"
              : "oauthWaiting",
          )}
        </p>
        <div className="dialog-actions">
          {onManual && (
            <button type="button" onClick={onManual}>
              {t("oauthUseManual")}
            </button>
          )}
          <a href={login.url} target="_blank" rel="noopener noreferrer">
            {t("oauthOpenAuthorization")}
          </a>
        </div>
      </div>
    </Modal>
  );
}
