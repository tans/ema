import { notify } from "./Toast";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";
import { ArrowLeft } from "react-feather";
import "daisyui/theme/light.css";
import "daisyui/components/button.css";
import "daisyui/components/input.css";
import "daisyui/components/badge.css";
import "./mail-history.css";
import AgentReply from "./AgentReply";
import ReactMarkdown from "react-markdown";
import remarkBreaks from "remark-breaks";
import remarkGfm from "remark-gfm";

const htmlToMarkdown = (html: string): string => {
  const doc = new DOMParser().parseFromString(html, "text/html");
  doc.body.querySelectorAll("script,style,noscript,svg,iframe,link").forEach(el => el.remove());
  const md: string[] = [];
  const BLOCK = new Set([
    "P", "DIV", "SECTION", "ARTICLE", "HEADER", "FOOTER", "MAIN", "UL", "OL",
    "BLOCKQUOTE", "PRE", "TABLE", "TR", "FIGCAPTION", "FIGURE", "ADDRESS", "FORM",
    "H1", "H2", "H3", "H4", "H5", "H6", "HR"
  ]);
  const walk = (node: Node) => {
    for (const child of Array.from(node.childNodes)) {
      if (child.nodeType === Node.TEXT_NODE) {
        md.push(child.textContent ?? "");
        continue;
      }
      if (child.nodeType !== Node.ELEMENT_NODE) continue;
      const el = child as HTMLElement;
      const tag = el.tagName.toLowerCase();
      if (tag === "br") { md.push("  \n"); continue; }
      if (tag === "a") {
        const href = el.getAttribute("href");
        const start = md.length; walk(el);
        const text = md.splice(start).join("").trim();
        md.push(text ? (href && !/^(javascript|#)/i.test(href) ? `[${text}](${href})` : text) : "");
        continue;
      }
      if (tag === "img") {
        const src = el.getAttribute("src"); const alt = el.getAttribute("alt") ?? "";
        md.push(`![${alt}](${src ?? ""})`); continue;
      }
      if (/^h[1-6]$/.test(tag)) {
        const start = md.length; walk(el);
        const text = md.splice(start).join("").trim();
        md.push(`\n\n${"#".repeat(Number(tag[1]))} ${text}\n\n`); continue;
      }
      if (tag === "li") {
        const start = md.length; walk(el);
        const text = md.splice(start).join("").trim();
        md.push(`\n- ${text}`); continue;
      }
      if (tag === "pre") {
        md.push("\n\n```\n" + (el.textContent ?? "").trim() + "\n```\n\n"); continue;
      }
      if (tag === "code") {
        const start = md.length; walk(el);
        const text = md.splice(start).join("").trim();
        md.push(`\`${text}\``); continue;
      }
      if (tag === "blockquote") {
        const start = md.length; walk(el);
        const text = md.splice(start).join("").trim();
        md.push(`\n\n> ${text.split("\n").join("\n> ")}\n\n`); continue;
      }
      if (tag === "hr") { md.push("\n\n---\n\n"); continue; }
      if (tag === "strong" || tag === "b") {
        const start = md.length; walk(el);
        const text = md.splice(start).join("").trim();
        md.push(`**${text}**`); continue;
      }
      if (tag === "em" || tag === "i") {
        const start = md.length; walk(el);
        const text = md.splice(start).join("").trim();
        md.push(`*${text}*`); continue;
      }
      if (tag === "table") { md.push("\n\n"); walk(el); md.push("\n\n"); continue; }
      if (BLOCK.has(el.tagName)) { md.push("\n\n"); walk(el); md.push("\n\n"); }
      else walk(el);
    }
  };
  walk(doc.body);
  return md.join("").replace(/[ \t]+\n/g, "\n").replace(/\n{3,}/g, "\n\n").trim();
};

type MailRecord = {
  id: string; message_id: string; direction: "in" | "out";
  sender: string; mailbox: string; recipient: string; cc: string; references: string;
  original_date: string; subject: string; body: string;
  kind: string; status: string; detail: string; archive_note: string; unread: boolean;
  created_at: number | null; sent_at: number | null; attempts: number | null;
};

const copy = {
  "zh-CN": {
    title: "邮件", back: "返回列表", metadata: "邮件信息", description: "查看 EMA 轮询到的新邮件和发出的邮件。记录保存在本机。",
    search: "搜索主题、正文、邮箱或邮件 ID", refresh: "刷新", loading: "正在加载邮件记录…",
    empty: "还没有邮件记录", noMatches: "没有找到匹配的邮件", filteredEmpty: "当前过滤条件下没有邮件", filterHint: "打开工具栏的过滤按钮可调整显示的邮件类型。", emptyHelp: "配置邮箱后，新收到的邮件会自动保存在这里。",
    select: "选择一封邮件查看详情", in: "收件", out: "发件", reply: "回复", from: "发件人", to: "收件人", mailbox: "收件邮箱", cc: "抄送", references: "关联邮件 ID", originalDate: "邮件日期",
    recorded: "记录时间", sentAt: "SMTP 接受时间", attempts: "发送尝试", messageId: "邮件 ID",
    content: "邮件正文", lastError: "最近一次发送错误", noBody: "没有可显示的正文", unknown: "未知", noSubject: "（无主题）",
    previous: "上一页", next: "下一页", page: "第", pageEnd: "页", failed: "加载失败，请刷新重试。",
    kinds: {
      echo: "回环", unrelated: "无关", new_task: "新任务", resume_task: "继续任务", invalid: "已拒绝",
      new_task_ack: "新任务回执", resume_ack: "继续回执", progress: "进度", result: "结果", error: "错误", hook: "Hook", test: "测试", query:"查询回信",task_query:"任务查询",device:"设备报到"
    }, legacyKind: "历史邮件",
    notes: {
      local_reply: "从 EMA 内提交的会话指令；回执和结果通过邮件返回。",
      html: "此邮件为 HTML 格式，已转为可读文本。", truncated: "正文超过 20 万字符，已截断。",
      html_truncated: "此邮件为 HTML 格式，已转为可读文本（源文本超过 20 万字符，已截断）。",
      too_large: "邮件超过 16 MiB，仅保存邮件头信息。", unreadable: "邮件正文无法解析。",
      unavailable: "服务器没有返回邮件内容。", legacy: "升级前只记录了邮件 ID；正文及主题无法从此记录还原。"
    }
  },
  en: {
    title: "Mail", back: "Back to list", metadata: "Message information", description: "Review new mail polled and sent by EMA. Records stay on this device.",
    search: "Search subject, body, address or message ID", refresh: "Refresh", loading: "Loading mail history…",
    empty: "No mail records yet", noMatches: "No matching mail", filteredEmpty: "No mail under the current filters", filterHint: "Use the filter button in the toolbar to adjust which mail types are shown.", emptyHelp: "New mail appears here automatically once your mailbox is configured.",
    select: "Select a message to see its details", in: "Received", out: "Sent", reply: "Reply", from: "From", to: "To", mailbox: "Mailbox", cc: "Cc", references: "Related message IDs", originalDate: "Message date",
    recorded: "Recorded", sentAt: "Accepted by SMTP", attempts: "Send attempts", messageId: "Message ID",
    content: "Message body", lastError: "Most recent send error", noBody: "No body available", unknown: "Unknown", noSubject: "(No subject)",
    previous: "Previous", next: "Next", page: "Page", pageEnd: "", failed: "Could not load history. Refresh to retry.",
    kinds: {
      echo: "Echo", unrelated: "Unrelated", new_task: "New task", resume_task: "Resume", invalid: "Rejected",
      new_task_ack: "Task ack", resume_ack: "Resume ack", progress: "Progress", result: "Result", error: "Error", hook: "Hook", test: "Test", query:"Query response",task_query:"Task query",device:"Device report"
    }, legacyKind: "Legacy",
    notes: {
      local_reply: "Conversation instruction submitted in EMA. Acknowledgment and results arrive by email.",
      html: "This message is HTML and was converted to readable text.", truncated: "The body exceeded 200,000 characters and was truncated.",
      html_truncated: "This message is HTML and was converted to readable text (source exceeded 200,000 characters and was truncated).",
      too_large: "This message exceeded 16 MiB; only headers were recorded.", unreadable: "The body could not be parsed.",
      unavailable: "The server did not return the message body.", legacy: "Only the message ID was recorded before this update; its subject and body cannot be recovered here."
    }
  }
};

export function mailSubjectDisplay(subject: string, kind: string) {
  let title = subject.trim();
  const tags: string[] = [];
  // Only consecutive leading metadata tokens belong to the list's second line.
  while (title.startsWith("[")) {
    const match = /^\[([^\[\]\r\n]+)\]\s*/.exec(title);
    if (!match || !match[1].trim()) break;
    tags.push(match[1].trim());
    title = title.slice(match[0].length);
  }
  const labels = [kind, copy.en.kinds[kind as keyof typeof copy.en.kinds],
    copy["zh-CN"].kinds[kind as keyof typeof copy.en.kinds]];
  const showKind = !tags.some(tag => labels.some(label => label?.toLowerCase() === tag.toLowerCase()));
  return { title, tags, showKind };
}

export default function MailHistory({ language, search, version, hiddenKinds = {} }:
  { language: "zh-CN" | "en"; search: string; version: number; hiddenKinds?: Record<string, boolean> }) {
  const t = copy[language];
  const [page, setPage] = useState(0);
  const [replyVersion, setReplyVersion] = useState(0);
  const [rows, setRows] = useState<MailRecord[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  const [mailVersion, setMailVersion] = useState(0);
  const [unreadCount, setUnreadCount] = useState(0);
  useEffect(() => {
    let current = true;
    let received = false;
    const subscription = listen<number>("ema-mail-changed", event => {
      if (!current) return;
      received = true;
      setUnreadCount(event.payload);
      setMailVersion(value => value + 1);
    });
    void subscription.then(() => invoke<number>("get_unread_count")).then(count => {
      if (current && !received) setUnreadCount(count);
    }).catch(console.error);
    return () => { current = false; void subscription.then(unlisten => unlisten()); };
  }, []);

  const hiddenKindsKey = JSON.stringify(Object.keys(hiddenKinds).filter(kind => hiddenKinds[kind]).sort());
  useEffect(() => { setPage(0); }, [search, hiddenKindsKey]);

  const lastRequest = useRef("");
  useEffect(() => {
    let current = true;
    const request = JSON.stringify([search, page, version, replyVersion, hiddenKindsKey]);
    const interactive = lastRequest.current !== request;
    lastRequest.current = request;
    setLoading(true);
    const timer = window.setTimeout(() => {
      invoke<MailRecord[]>("get_mail_history", { search, offset: page * 50, hiddenKinds: JSON.parse(hiddenKindsKey) })
        .then(items => {
          if (!current) return;
          setRows(items);
          setSelected(previous => items.slice(0, 50).some(item => item.id === previous) ? previous : null);
          setError("");
        })
        .catch(err => {
          if (!current) return;
          if (interactive) { setError(String(err)); notify(`${t.failed} ${String(err)}`, "error"); }
          else console.error("Background mail refresh failed", err);
        })
        .finally(() => { if (current) setLoading(false); });
    }, 200);
    return () => { current = false; window.clearTimeout(timer); };
  }, [search, page, version, replyVersion, mailVersion, hiddenKindsKey]);

    const note = (key: string) => t.notes[key as keyof typeof t.notes] ?? "";
  const filteredRows = rows.filter(mail => !hiddenKinds[mail.kind]);
  const displayBody = (body: string) => body.replace(/^EMA-Message:[^\r\n]*(?:\r?\n)+\s*/i, "").replace(/\r?\n\r?\n------\r?\nEMA-Message: v=1;[^\r\n]*\s*$/, "");
  const selectedMail = !error ? filteredRows.slice(0, 50).find(item => item.id === selected) : undefined;
  const selectedBody = selectedMail
    ? htmlToMarkdown(displayBody(selectedMail.body))
    : "";
  // A committed detail render is the only read trigger. Refreshing a selected
  // queued message into a sent one must not silently consume its new unread state.
  useEffect(() => {
    if (!selectedMail?.unread) return;
    const id = selectedMail.id;
    let frame = 0;
    let marked = false;
    const afterDisplay = () => {
      if (document.visibilityState !== "visible" || marked) return;
      window.cancelAnimationFrame(frame);
      // Allow a paint between commit and persistence; cancel if the detail closes.
      frame = window.requestAnimationFrame(() => {
        frame = window.requestAnimationFrame(() => {
          if (document.visibilityState !== "visible" || marked) return;
          marked = true;
          void invoke("mark_mail_read", { id }).then(() => {
            setRows(items => items.map(item => item.id === id ? { ...item, unread: false } : item));
          }).catch(err => notify(`${language === "zh-CN" ? "标为已读失败" : "Could not mark as read"}: ${err}`, "error"));
        });
      });
    };
    afterDisplay();
    document.addEventListener("visibilitychange", afterDisplay);
    return () => { window.cancelAnimationFrame(frame); document.removeEventListener("visibilitychange", afterDisplay); };
  }, [selectedMail?.id]);
  const date = (value: number | null) => value ? new Date(value * 1000).toLocaleString(language) : t.unknown;
  const shortDate = (value: number | null) => value ? new Date(value * 1000).toLocaleString(language, {
    month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hour12: false
  }) : t.unknown;
  const badge = (mail: MailRecord) => {
    const label = t.kinds[mail.kind as keyof typeof t.kinds] ?? (mail.kind || t.legacyKind);
    const tone = ["error", "invalid"].includes(mail.kind) ? "error"
      : ["new_task", "resume_task"].includes(mail.kind) ? "task"
      : ["result", "hook"].includes(mail.kind) ? "result"
      : ["new_task_ack", "resume_ack", "progress"].includes(mail.kind) ? "progress" : "neutral";
    return <span className={`badge badge-sm mail-kind mail-kind-${tone}`} title={mail.kind || t.legacyKind}>{label}</span>;
  };
  return <section className="history-page" aria-label={t.title}>
    <p className="history-unread-summary" title={language === "zh-CN"
      ? "EMA 本机未读，与邮箱已读状态独立。新任务、继续任务、拒绝记录，以及发送成功的回执、进度、结果、错误和 Hook；不含回环、无关、测试、本地指令。总数不受搜索、分页和类型过滤影响。"
      : "EMA local unread is independent of IMAP Seen. Includes new/resumed/rejected tasks and SMTP-accepted acknowledgments, progress, results, errors and hooks; excludes echoes, unrelated mail, tests and local instructions. Search, paging and type filters do not affect the total."}>
      {language === "zh-CN" ? `本机未读 ${unreadCount} · 所有类型与页面` : `${unreadCount} unread on this device · all types and pages`}
    </p>
    {loading && rows.length === 0 && <p className="history-message" role="status">{t.loading}</p>}
    {!loading && !error && filteredRows.length === 0 && <div className="history-message"><strong>{rows.length > 0 ? t.filteredEmpty : (search ? t.noMatches : t.empty)}</strong>
      {rows.length > 0 ? <p>{t.filterHint}</p> : (!search && <p>{t.emptyHelp}</p>)}</div>}
    {!error && filteredRows.length > 0 && <>
      <div className={"history-layout " + (selectedMail ? "reading" : "")}>
        <div className="history-list" aria-label={t.title}>
          {filteredRows.slice(0, 50).map(mail => {
            const subject = mailSubjectDisplay(mail.subject, mail.kind);
            return <button type="button" key={mail.id}
              className={"history-row " + (mail.id === selected ? "selected " : "") + (mail.unread ? "unread" : "")}
              aria-label={mail.unread ? `${language === "zh-CN" ? "未读" : "Unread"}: ${mail.subject || t.noSubject}` : undefined}
              title={mail.subject || t.noSubject}
              aria-pressed={mail.id === selected} onClick={() => setSelected(mail.id)}>
              <span className="history-row-top"><strong>{subject.title || t.noSubject}</strong></span>
              <span className="history-row-bottom">
                <span className="history-row-metadata">
                  {subject.tags.length > 0 && <span className="history-subject-tags">
                    {subject.tags.map((tag, index) => <span key={index} title={tag}
                      className="badge badge-sm mail-kind mail-kind-neutral history-subject-tag">{tag}</span>)}
                  </span>}
                  {subject.showKind && badge(mail)}
                  <span className="history-address" title={mail.sender || t.unknown}>{mail.sender || t.unknown}</span>
                </span>
                <time title={date(mail.created_at)}>{shortDate(mail.created_at)}</time>
              </span>
            </button>;
          })}
        </div>
        {selectedMail && <article className="history-detail" aria-live="polite">
            <button type="button" className="btn btn-ghost detail-back" onClick={() => setSelected(null)}><ArrowLeft size={16}/>{t.back}</button>
            <AgentReply recordId={selectedMail.id} language={language} version={version + replyVersion} onSubmitted={() => setReplyVersion(value => value + 1)}/>
            <hr className="detail-divider"/>
            <div className="history-detail-top">{badge(selectedMail)}
              <time>{selectedMail.original_date || date(selectedMail.created_at)}</time></div>
            <h2>{selectedMail.subject || t.noSubject}</h2>
            <div className="message-meta">
              <span>{t.from}: {selectedMail.sender || t.unknown}</span>
              <span>{t.to}: {selectedMail.recipient || t.unknown}</span>
              {selectedMail.cc && <span>{t.cc}: {selectedMail.cc}</span>}
              {selectedMail.mailbox && <span>{t.mailbox}: {selectedMail.mailbox}</span>}
            </div>
            {selectedMail.direction === "out" && selectedMail.detail && <p className="history-error"><strong>{t.lastError}: </strong>{selectedMail.detail}</p>}
            {note(selectedMail.archive_note) && <p className="history-note">{note(selectedMail.archive_note)}</p>}
            {!selectedMail.body
              ? <pre>{t.noBody}</pre>
              : <div className="history-markdown">
                  <ReactMarkdown remarkPlugins={[remarkBreaks, remarkGfm]}>{selectedBody}</ReactMarkdown>
                </div>}
        </article>}
      </div>
      <div className="history-pagination"><button type="button" className="btn btn-ghost btn-sm" disabled={page === 0} onClick={() => setPage(page - 1)}>{t.previous}</button>
        <span>{t.page} {page + 1} {t.pageEnd}</span>
        <button type="button" className="btn btn-ghost btn-sm" disabled={filteredRows.length <= 50} onClick={() => setPage(page + 1)}>{t.next}</button></div>
    </>}
  </section>;
}
