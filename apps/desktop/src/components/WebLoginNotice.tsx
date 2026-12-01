import { useEffect, useRef, useState } from "react";
import { ChevronDown, KeyRound } from "lucide-react";
import { api, errorMessage, type Service } from "../api";
import { useSettings } from "../state/settings";
import { toast } from "./Toast";

const WEB_SERVICES = [
  { service: "jira", label: "Jira" },
  { service: "confluence", label: "Wiki" },
] as const;

export function WebLoginNotice() {
  const { isReady, webAccess } = useSettings();
  const pending = WEB_SERVICES.filter(({ service }) => isReady(service) && webAccess(service) === "loginRequired");
  if (pending.length === 0) return null;
  return <WebLoginAction key={pending.map(({ service }) => service).join(",")} pending={pending} />;
}

function WebLoginAction({ pending }: { pending: (typeof WEB_SERVICES)[number][] }) {
  const [open, setOpen] = useState(false);
  const [opening, setOpening] = useState(false);
  const anchor = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const firstChoice = useRef<HTMLButtonElement>(null);
  const multiple = pending.length > 1;

  useEffect(() => {
    if (!open) return;
    firstChoice.current?.focus();
    const closeOutside = (event: Event) => {
      if (event.target instanceof Node && !anchor.current?.contains(event.target)) setOpen(false);
    };
    document.addEventListener("pointerdown", closeOutside);
    document.addEventListener("focusin", closeOutside);
    return () => {
      document.removeEventListener("pointerdown", closeOutside);
      document.removeEventListener("focusin", closeOutside);
    };
  }, [open]);

  const login = async (service: Service) => {
    if (opening) return;
    if (open) trigger.current?.focus();
    setOpen(false);
    setOpening(true);
    try {
      await api.webLogin(service);
    } catch (error) {
      toast(`无法打开网页登录窗口：${errorMessage(error)}`, true);
    } finally {
      setOpening(false);
    }
  };

  return (
    <div className="web-login-notice" ref={anchor} onKeyDown={(event) => {
      if (event.key !== "Escape" || !open) return;
      event.stopPropagation();
      setOpen(false);
      trigger.current?.focus();
    }}>
      <button
        type="button"
        className="btn web-login-trigger"
        ref={trigger}
        aria-expanded={multiple ? open : undefined}
        aria-controls={multiple ? "web-login-choices" : undefined}
        aria-disabled={opening}
        title="网页登录后可查看附件和图片"
        onClick={() => {
          if (opening) return;
          if (multiple) setOpen(!open);
          else void login(pending[0].service);
        }}
      >
        <KeyRound size={14} />
        <span>{pending.map(({ label }) => label).join("、")} 需要网页登录</span>
        {multiple && <ChevronDown size={13} />}
      </button>
      {multiple && (
        <div id="web-login-choices" className="web-login-choices" hidden={!open}>
          {pending.map(({ service, label }, index) => (
            <button key={service} ref={index === 0 ? firstChoice : undefined} type="button" className="btn subtle" onClick={() => void login(service)}>
              登录 {label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
