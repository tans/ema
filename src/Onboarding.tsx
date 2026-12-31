import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";

export type Language = "zh-CN" | "en";
export type MailChecks = { imap: string | null; smtp: string | null };
type Agent = {
  name: string; prefix: string; enabled: boolean; installed: boolean; supported: boolean;
  available: boolean; auth: "signed_in" | "signed_out" | "unknown";
};
type Attempt = { mailbox: string; sender: string; agent: string; prefix: string; subject: string; body: string };
export type Guide = {
  step: 1 | 2 | 3; disposition: "open" | "skipped" | "completed";
  mailbox?: string; agent?: string; attempt?: Attempt;
};
type Progress = {
  inbound: string; task: string | null; started: boolean;
  ack: string | null; ack_attempts: number | null; result: string | null; result_attempts: number | null;
  task_number: number | null; session_number: number | null;
};
export type ReceivingStatus = {
  paused: boolean; configured: boolean; trusted_sender: boolean;
  imap: boolean | null; smtp: string | null; smtp_delivery_failed: boolean; last_successful_poll: number | null; running_tasks: number;
};

const storageKey = "ema.first-mail.v1";
export const newGuide: Guide = { step: 1, disposition: "open" };
export function readGuide(): Guide | null {
  try {
    const value = JSON.parse(localStorage.getItem(storageKey) ?? "null");
    if ([1, 2, 3].includes(value?.step) && ["open", "skipped", "completed"].includes(value.disposition)) return value;
  } catch { /* Recover from an unreadable local webview preference. */ }
  return null;
}
export function writeGuide(guide: Guide) {
  localStorage.setItem(storageKey, JSON.stringify(guide));
}
export function shouldOpenGuide(guide: Guide | null, mailboxReady: boolean) {
  return guide ? guide.disposition === "open" : !mailboxReady;
}

const tr = (language: Language, zh: string, en: string) => language === "zh-CN" ? zh : en;

export function useReceivingStatus(active: boolean) {
  const [status, setStatus] = useState<ReceivingStatus | null>(null);
  const refresh = useCallback(async () => {
    try { setStatus(await invoke<ReceivingStatus>("receiving_status")); }
    catch { setStatus(null); }
  }, []);
  useEffect(() => {
    if (!active) return;
    void refresh();
    const interval = window.setInterval(refresh, 2000);
    return () => window.clearInterval(interval);
  }, [active, refresh]);
  return { status, refresh };
}

export function useDetectedAgents(active: boolean, revision: string) {
  const [agents, setAgents] = useState<Agent[] | null>(null);
  const [error, setError] = useState(false);
  const [attempt, retry] = useState(0);
  useEffect(() => {
    if (!active) return;
    let current = true;
    setAgents(null);
    setError(false);
    invoke<Agent[]>("detect_agents").then(items => { if (current) setAgents(items); })
      .catch(() => { if (current) setError(true); });
    return () => { current = false; };
  }, [active, revision, attempt]);
  return { agents, error, retry: () => retry(value => value + 1) };
}
type Discovery = ReturnType<typeof useDetectedAgents>;
const agentName = (name: string) => ({ codex: "Codex", cc: "Claude Code", pi: "Pi" } as Record<string, string>)[name] ?? name;
const canTry = (agent: Agent) => agent.enabled && agent.available && agent.auth !== "signed_out";

function agentState(agent: Agent, l: Language) {
  if (!agent.enabled) return tr(l, "路由已停用", "Route disabled");
  if (!agent.supported) return tr(l, "此引导不支持该 Agent", "Unavailable in this guide");
  if (!agent.installed) return tr(l, "未安装", "Not installed");
  if (!agent.available) return tr(l, "已安装 · 命令检查失败", "Installed · CLI check failed");
  if (agent.auth === "signed_out") return tr(l, "已安装 · 未登录", "Installed · Signed out");
  if (agent.auth === "signed_in") return tr(l, "已安装 · 本机已登录", "Installed · Local sign-in detected");
  return tr(l, "已安装 · 认证未验证", "Installed · Authentication unverified");
}

export function ConnectionResults({ checks, language: l }: { checks: MailChecks; language: Language }) {
  const describe = (code: string | null, protocol: string) => {
    if (code === null) return tr(l, "已验证", "Verified");
    if (code === "credentials") return tr(l, "登录失败，请检查用户名及应用密码或授权码", "Sign-in failed. Check the username and app password or authorization code.");
    if (code === "inbox") return tr(l, "无法打开收件箱，请检查邮箱的 IMAP 权限", "The inbox could not be opened. Check IMAP access.");
    return tr(l, `连接失败，请检查 ${protocol} 主机、端口、TLS 和网络`, `Check the ${protocol} host, port, TLS and network.`);
  };
  return <ul className="connection-results" aria-live="polite">
    <li>IMAP · {describe(checks.imap, "IMAP")}</li>
    <li>SMTP · {describe(checks.smtp, "SMTP")}</li>
  </ul>;
}

export function DailyStatus({ language: l, status, discovery, opened, setOpened, changePause, pending }: {
  language: Language; status: ReceivingStatus | null; discovery: Discovery; opened: boolean;
  setOpened: (opened: boolean) => void; changePause: (paused: boolean) => void; pending: boolean;
}) {
  const state = status?.paused ? "paused"
    : !status ? "unavailable" : !status.configured || !status.trusted_sender ? "setup"
    : status.imap === false || status.smtp_delivery_failed || (status.smtp !== null && status.smtp !== "ok") ? "error"
    : status.running_tasks > 0 ? "running"
    : status.imap && status.smtp === "ok" ? "ready" : "checking";
  const names = {
    paused: tr(l, "收件已暂停", "Paused"), running: tr(l, "运行中", "Running"),
    error: tr(l, "连接异常", "Connection issue"), ready: tr(l, "收发就绪", "Mail ready"),
    setup: tr(l, "需配置", "Setup needed"), unavailable: tr(l, "状态不可用", "Status unavailable"),
    checking: tr(l, "检查中", "Checking"),
  };
  return <div className="daily-status">
    <button className="btn btn-ghost status-trigger" type="button" data-state={state} aria-expanded={opened}
      aria-controls={opened ? "ema-status-panel" : undefined} onClick={() => setOpened(!opened)}>{names[state]}</button>
    {opened && <div className="status-panel" id="ema-status-panel">
      <dl>
        <dt>IMAP</dt><dd>{!status?.configured ? tr(l, "缺少邮箱配置或凭据", "Mailbox or credentials missing")
          : status.imap === null ? tr(l, "等待检查", "Awaiting check")
          : status.imap ? tr(l, "轮询成功", "Poll succeeded") : tr(l, "收件失败，检查设置或重试", "Inbox check failed. Review settings or retry.")}</dd>
        <dt>SMTP</dt><dd>{status?.smtp_delivery_failed ? tr(l, "最近发件尝试失败", "Latest send attempt failed")
          : status?.smtp === "ok" ? tr(l, "已验证", "Verified")
          : status?.smtp === "credentials" ? tr(l, "登录失败", "Sign-in failed")
          : status?.smtp === "connect" ? tr(l, "连接失败", "Connection failed")
          : tr(l, "等待检查", "Awaiting check")}</dd>
        <dt>{tr(l, "最近成功轮询", "Last successful poll")}</dt>
        <dd>{status?.last_successful_poll ? new Date(status.last_successful_poll * 1000).toLocaleString(l) : "—"}</dd>
        <dt>{tr(l, "运行中的任务", "Running tasks")}</dt><dd>{status?.running_tasks ?? "—"}</dd>
      </dl>
      {status?.configured && !status.trusted_sender && <p>{tr(l, "尚未设置可信发件人", "No trusted sender configured")}</p>}
      <AgentSummary language={l} discovery={discovery}/>
      <div className="guide-actions">
        {status?.configured && <button type="button" className="btn btn-ghost" disabled={pending} onClick={() => changePause(!status.paused)}>
          {status.paused ? tr(l, "恢复收件", "Resume receiving") : tr(l, "暂停收件", "Pause receiving")}
        </button>}
        <button type="button" className="btn btn-ghost" onClick={discovery.retry}>{tr(l, "重新检测 Agent", "Recheck Agents")}</button>
      </div>
    </div>}
  </div>;
}

function AgentSummary({ language: l, discovery }: { language: Language; discovery: Discovery }) {
  if (discovery.error) return <p>{tr(l, "Agent 检测失败，可重试。", "Agent check failed. Try again.")}</p>;
  if (!discovery.agents) return <p>{tr(l, "正在检测 Agent…", "Checking Agents…")}</p>;
  const supported = discovery.agents.filter(agent => agent.supported);
  return supported.length ? <ul className="agent-summary">{supported.map(agent =>
    <li key={agent.name}>{agentName(agent.name)} · {agentState(agent, l)}</li>)}</ul>
    : <p>{tr(l, "没有配置可用于测试的 Agent。", "No Agent is configured for this test.")}</p>;
}

export function ChooseAgent({ language: l, discovery, guide, update }: {
  language: Language; discovery: Discovery; guide: Guide; update: (guide: Guide) => void;
}) {
  const items = discovery.agents?.filter(agent => agent.supported) ?? [];
  const preferred = items.find(agent => agent.name === guide.agent && canTry(agent))
    ?? items.find(agent => canTry(agent) && agent.auth === "signed_in") ?? items.find(canTry);
  return <>
    <p className="field-hint">{tr(l, "权限沿用 Agent 的本机设置，邮件执行权限由下一步实际任务验证。", "EMA uses the Agent’s local permissions. The next step verifies actual mail execution.")}</p>
    {items.length ? <fieldset className="guide-agents">
      <legend>{tr(l, "本机 Agent 和主题前缀", "Local Agents and subject prefixes")}</legend>
      {items.map(agent => <label key={agent.name} className="guide-agent">
        <input type="radio" name="guide-agent" disabled={!canTry(agent)} checked={preferred?.name === agent.name}
          onChange={() => update({ ...guide, agent: agent.name })}/>
        <span>{agentName(agent.name)} <code>{agent.prefix}</code></span>
        <span>{agentState(agent, l)}</span>
      </label>)}
    </fieldset> : <AgentSummary language={l} discovery={discovery}/>}
    <p className="field-hint">{tr(l, "请在本机安装所需 CLI 并按其指引登录。认证未验证时，先在终端确认账户可用。", "Install the CLI and sign in using its instructions. If authentication is unverified, check the account in your terminal.")}</p>
    <div className="guide-actions">
      <button type="button" className="btn btn-ghost" onClick={discovery.retry}>{tr(l, "重新检测", "Recheck")}</button>
      <button type="button" className="btn primary-button" disabled={!preferred} onClick={() => {
        if (!preferred) return;
        const attempt = guide.attempt?.agent === preferred.name && guide.attempt.prefix === preferred.prefix ? guide.attempt : undefined;
        update({ ...guide, step: 3, agent: preferred.name, attempt });
      }}>{tr(l, "继续", "Continue")}</button>
    </div>
  </>;
}

export function firstMailCanConfirm(progress: Progress | null) {
  return progress?.task === "completed" && progress.started && progress.ack === "sent" && progress.result === "sent";
}

function progressLabels(progress: Progress | null, l: Language) {
  const t = (zh: string, en: string) => tr(l, zh, en);
  const inboundStatus = progress?.inbound;
  const rejection: Record<string, string> = {
    unauthorized: t("发件人未授权", "Sender is not allowlisted"), wrong_device: t("设备 ID 不匹配", "Device ID does not match"),
    not_installed: t("Agent 未安装", "Agent is not installed"), unavailable_runner: t("Agent 命令不可用", "Agent CLI unavailable"),
    unsupported_runner: t("缺少执行适配器", "Execution adapter unavailable"), awaiting_directory: t("等待确认目录", "Waiting for directory confirmation"),
    retry: t("处理失败，等待自动重试", "Processing failed; retry pending"), empty: t("邮件正文为空", "Message body is empty"),
  };
  const delivery = (state: string | null | undefined, attempts: number | null | undefined) => {
    if (state === "sent") return t("SMTP 已接受", "Accepted by SMTP");
    if (state === "failed" || state === "cancelled" || state === "unknown") return t("发件未确认，请看邮件日志", "Send unconfirmed. Check the mail log.");
    if (state === "queued" && attempts) return t("发件失败，等待重试", "Send failed; retry pending");
    return t("等待发件", "Awaiting send");
  };
  return [
    [t("收件", "Received"), progress ? t("已收件", "Received") : t("等待测试邮件", "Awaiting test mail")],
    [t("受理", "Accepted"), progress?.task
      ? (progress.task === "awaiting_directory" ? rejection.awaiting_directory : delivery(progress.ack, progress.ack_attempts))
      : inboundStatus && !["processing", "queued"].includes(inboundStatus)
        ? rejection[inboundStatus] ?? t("邮件未受理，请看邮件日志", "Mail was not accepted. Check the mail log.")
        : t("等待受理", "Awaiting acceptance")],
    [t("执行", "Execution"), progress?.task === "running" ? t("运行中", "Running")
      : progress?.task === "completed" && progress.started ? t("已完成", "Completed")
      : progress?.task === "failed" ? t("执行失败，请检查结果邮件和本机 Agent", "Execution failed. Check the result mail and the local Agent.")
      : progress?.task === "interrupted" ? t("已中断", "Interrupted") : t("等待执行", "Awaiting execution")],
    [t("结果邮件", "Result mail"), delivery(progress?.result, progress?.result_attempts)],
  ];
}

export function FirstMail({ language: l, guide, update, mailbox, senders, discovery, status, checkNow,
  receiving, resume, pausePending, finish }: {
  language: Language; guide: Guide; update: (guide: Guide) => void; mailbox: string; senders: string[];
  discovery: Discovery; status: ReceivingStatus | null; checkNow: () => void; receiving: boolean;
  resume: () => void; pausePending: boolean; finish: () => void;
}) {
  const [sender, setSender] = useState(senders[0] ?? "");
  const [progress, setProgress] = useState<Progress | null>(null);
  const [progressError, setProgressError] = useState(false);
  const [copyMessage, setCopyMessage] = useState("");
  const [preparing, setPreparing] = useState(false);
  const [prepareError, setPrepareError] = useState(false);
  const attempt = guide.attempt?.mailbox === mailbox && senders.includes(guide.attempt.sender) ? guide.attempt : undefined;
  const selectedAgent = discovery.agents?.find(agent => agent.name === guide.agent && canTry(agent));
  const t = (zh: string, en: string) => tr(l, zh, en);
  useEffect(() => {
    setProgress(null);
    setProgressError(false);
    setCopyMessage("");
    if (!attempt) return;
    let current = true;
    let pending = false;
    const poll = async () => {
      if (pending) return;
      pending = true;
      try {
        const result = await invoke<Progress | null>("first_mail_progress", {
          mailbox: attempt.mailbox, sender: attempt.sender, subject: attempt.subject, agent: attempt.agent,
        });
        if (current) { setProgress(result); setProgressError(false); }
      } catch {
        if (current) { setProgress(null); setProgressError(true); }
      } finally { pending = false; }
    };
    void poll();
    const interval = window.setInterval(poll, 1500);
    return () => { current = false; window.clearInterval(interval); };
  }, [attempt]);

  if (guide.disposition === "completed") return <>
    <p>{t("已确认收到回信。直接回复该邮件，即可继续同一个会话。", "Reply directly to the result email to continue the same session.")}</p>
    <button type="button" className="btn primary-button" onClick={finish}>{t("进入会话", "Open sessions")}</button>
  </>;

  const canSend = status?.imap === true && status.smtp === "ok" && !status.paused;
  const fields = attempt ? [
    [t("收件人", "To"), mailbox], [t("主题", "Subject"), attempt.subject], [t("正文", "Body"), attempt.body],
  ] : [];

  async function prepareMail() {
    if (!selectedAgent || preparing) return;
    setPreparing(true);
    setPrepareError(false);
    try {
      const draft = await invoke<Attempt>("prepare_first_mail", { sender, agent: selectedAgent.name });
      update({ ...guide, attempt: draft });
    } catch {
      setPrepareError(true);
    } finally { setPreparing(false); }
  }

  async function copy(label: string, value: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopyMessage(t(`已复制${label}`, `Copied ${label}`));
    } catch { setCopyMessage(t("请选中文本并手动复制。", "Select the text and copy it manually.")); }
  }
  return <>
    {status?.paused
      ? <button type="button" className="btn btn-ghost" disabled={pausePending} onClick={resume}>{t("收件已暂停 · 恢复收件", "Receiving paused · Resume")}</button>
      : <button type="button" className="btn btn-ghost" disabled={receiving || !status?.configured} onClick={checkNow}>
        {receiving ? t("正在收件…", "Checking inbox…") : t("立即收件", "Check inbox now")}
      </button>}
    {!canSend && <p className="field-hint">{t("请等首次收件和 SMTP 检测成功后再发测试邮件。", "Wait for the first inbox poll and SMTP check before sending the test.")}</p>}
    {status?.imap === false && <p role="alert">{t("收件失败，请核对邮箱设置并重试。", "Inbox check failed. Review mailbox settings and retry.")}</p>}
    {status?.smtp && status.smtp !== "ok" && <p role="alert">{t("SMTP 暂不可用，请核对发件设置并重试。", "SMTP is unavailable. Review outgoing settings and retry.")}</p>}
    {!attempt && <>
      <label className="field"><span>{t("可信发件人", "Trusted sender")}</span>
        <select value={sender} onChange={event => setSender(event.target.value)}>{senders.map(address => <option key={address}>{address}</option>)}</select>
      </label>
      <button type="button" className="btn primary-button" disabled={!canSend || !senders.includes(sender) || !selectedAgent || preparing}
        onClick={() => void prepareMail()}>{t("生成测试邮件", "Prepare test email")}</button>
      {discovery.agents && !selectedAgent && <p className="field-hint">{t("请返回上一步，选择可运行的 Agent。", "Go back and choose an Agent that can run.")}</p>}
      {prepareError && <p role="alert">{t("无法生成测试邮件，请确认邮箱与 Agent 可用后重试。", "Could not prepare the email. Check the mailbox and Agent and retry.")}</p>}
    </>}
    {attempt && <>
      <p>{t(`请从 ${attempt.sender} 新建纯文本邮件，原样粘贴后发送。`, `Compose a new plain-text email from ${attempt.sender}, paste the fields as shown and send.`)}</p>
      {canSend && fields.map(([label, value]) => <div className="guide-copy" key={label}>
        <label className="field"><span>{label}</span>{label === t("正文", "Body")
          ? <textarea aria-label={label} readOnly rows={3} value={value}/> : <input className="input" aria-label={label} readOnly value={value}/>}</label>
        <button type="button" className="btn btn-ghost" aria-label={t(`复制${label}`, `Copy ${label}`)} onClick={() => void copy(label, value)}>{t("复制", "Copy")}</button>
      </div>)}
      <span role="status">{copyMessage}</span>
      {progressError ? <p role="alert">{t("暂时无法读取真实进度，稍后自动重试。", "Progress is temporarily unavailable. Retrying automatically.")}</p>
        : <dl className="guide-progress" aria-live="polite">{progressLabels(progress, l).map(([label, value]) =>
          <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>}
      {progress?.session_number != null && progress.task_number != null && <p>S{progress.session_number} · T{progress.task_number}</p>}
      <p className="field-hint">{t("请在可信发件邮箱中查收 Agent 的结果邮件，并在收到后确认。", "Check the trusted sender’s inbox for the Agent result, then confirm receipt.")}</p>
      <div className="guide-actions">
        <button type="button" className="btn primary-button" disabled={!firstMailCanConfirm(progress)} onClick={() => {
          if (firstMailCanConfirm(progress)) update({ ...guide, disposition: "completed" });
        }}>{t("我已收到结果", "I received the result")}</button>
        {(!progress?.task || ["failed", "interrupted"].includes(progress.task) || ["failed", "cancelled", "unknown"].includes(progress.result ?? ""))
          && <button type="button" className="btn btn-ghost" onClick={() => update({ ...guide, attempt: undefined })}>
            {t("更换测试邮件", "Use a new test email")}
          </button>}
      </div>
    </>}
  </>;
}
