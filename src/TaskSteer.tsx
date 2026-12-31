import { invoke } from "@tauri-apps/api/core";
import { useRef, useState } from "react";
import "daisyui/components/textarea.css";

const states: Record<string, [string, string]> = {
  received: ["EMA 已收到", "Received by EMA"],
  sending: ["正在发送给 Agent", "Sending to Agent"],
  accepted: ["Agent 已接受，等待进入回合", "Accepted by Agent, awaiting entry"],
  entered: ["已进入原回合", "Entered original run"],
  rejected: ["Agent 拒绝", "Declined by Agent"],
  no_task: ["找不到你拥有的目标任务", "Target task not found for this owner"],
  wrong_device: ["设备不匹配", "Wrong device"],
  malformed: ["请输入 1 至 12,000 字", "Enter 1 to 12,000 characters"],
  not_running: ["任务尚未运行", "Task isn't running yet"],
  ended: ["回合已结束或正在中断", "Run ended or is being interrupted"],
  unsupported: ["此 Agent 不支持插话", "Steering unsupported by this Agent"],
  unavailable: ["原生插话接口不可用", "Native steering unavailable"],
  timeout: ["等待 Agent 响应超时，送达未知", "Agent response timed out, delivery unknown"],
  disconnected: ["Agent 已断开，进入回合未确认", "Agent disconnected, entry unconfirmed"],
  unconfirmed: ["回合已结束，进入回合未确认", "Run ended, entry unconfirmed"],
};

export function steerState(state: string, language: "zh-CN" | "en") {
  return states[state]?.[language === "zh-CN" ? 0 : 1] ?? state;
}

export default function TaskSteer({ id, target, available, language, onSubmitted }: {
  id: string;
  target: string;
  available: boolean;
  language: "zh-CN" | "en";
  onSubmitted: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [body, setBody] = useState("");
  const [feedback, setFeedback] = useState("");
  const [busy, setBusy] = useState(false);
  const request = useRef("");
  const submitting = useRef(false);
  const t = (zh: string, en: string) => language === "zh-CN" ? zh : en;
  const valid = body.trim() !== "" && Array.from(body.trim()).length <= 12000;
  async function submit() {
    if (submitting.current || !available || !valid) return;
    submitting.current = true;
    setBusy(true);
    setFeedback("");
    request.current ||= crypto.randomUUID();
    try {
      const state = await invoke<string>("steer_task", { taskId: id, requestId: request.current, body });
      setFeedback(steerState(state, language));
      request.current = "";
      if (["received", "sending", "accepted", "entered"].includes(state)) {
        setBody("");
        setOpen(false);
      }
      onSubmitted();
    } catch (error) {
      setFeedback(String(error));
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  }
  if (!available && !open && !feedback) return null;
  return <section className="agent-reply" aria-label={t("运行中插话", "Steer running task")}>
    {available && !open && <button className="btn btn-sm btn-outline" type="button" onClick={() => setOpen(true)}>
      {t("插话", "Steer")} · {target}
    </button>}
    {open && <form className="reply-compose" onSubmit={event => { event.preventDefault(); void submit(); }}>
      <label htmlFor="steer-instruction">{t("插话目标", "Steering target")} · {target}</label>
      <textarea className="textarea textarea-ghost" id="steer-instruction" rows={4} value={body}
        disabled={busy} onChange={event => { setBody(event.target.value); request.current = ""; }}/>
      <div className="reply-compose-footer">
        <span className="reply-hint">{available ? t("最多 12,000 字", "Up to 12,000 characters") : steerState("unavailable", language)}</span>
        <div>
          <button className="btn btn-sm btn-ghost" type="button" onClick={() => setOpen(false)} disabled={busy}>{t("收起", "Collapse")}</button>
          <button className="btn btn-sm btn-primary" type="submit" disabled={busy || !available || !valid}>{busy ? t("正在提交…", "Submitting…") : t("发送插话", "Send steer")}</button>
        </div>
      </div>
    </form>}
    {feedback && <p role="status" className="reply-hint">{feedback}</p>}
  </section>;
}
