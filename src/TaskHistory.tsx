import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { ArrowLeft, Terminal } from "react-feather";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkBreaks from "remark-breaks";
import AgentReply from "./AgentReply";
import TaskSteer, { steerState } from "./TaskSteer";
import "./task-history.css";
import "./mail-history.css";

type Lang="zh-CN"|"en";
type Task={id:string; number:number|null; mailbox:string; agent:string; subject:string; state:string; cwd:string|null;
  session_id:string; session_number:number|null; created_at:number|null; started_at:number|null; completed_at:number|null; result_delivery:string|null};
type Group={latest:Task;subject:string};
type Page={groups:Group[];has_more:boolean;counts:{running:number;queued:number;waiting:number;completed:number;failed:number;interrupted:number}};
type EventMail={record_id:string;kind:string;state:string;body:string;created_at:number|null;sent_at:number|null;attempts:number};
type SteerEvent={request_id:string;state:string;created_at:number};
type Detail={can_steer:boolean;steer_events:SteerEvent[];task:Task;instruction:string;result:string|null;reply_record_id:string|null;mail:EventMail[];related:Task[]};
const empty:Page={groups:[],has_more:false,counts:{running:0,queued:0,waiting:0,completed:0,failed:0,interrupted:0}};
const copy={
  "zh-CN":{title:"任务", all:"全部", active:"活跃",history:"历史",running:"运行中",queued:"已排队",waiting:"待补充",completed:"已完成",failed:"失败",interrupted:"已中断",resolved:"已续接",unknown:"未知",legacy:"旧记录",empty:"还没有匹配的任务",loading:"正在加载…",error:"无法读取任务，请刷新重试。",back:"返回任务",previous:"上一页",next:"下一页",received:"受理",started:"启动",finished:"结束",duration:"耗时",directory:"运行目录",instruction:"指令",result:"结果",reason:"失败原因",timeline:"任务时间线",ack:"受理回执",progress:"进度",mailResult:"结果邮件",delivery:"邮件投递",sent:"SMTP 已接受",sending:"待发送",failedMail:"发送失败",cancelledMail:"已取消",attempts:"尝试次数",related:"同一会话的其他任务",latest:"最新",raw:"展开邮件正文",unavailable:"暂无结果",noSubject:"无主题",select:"选择任务查看详情",newTask:"继续会话会生成新的任务号",noData:"旧记录时间未知",interrupt:"中断任务",interrupting:"正在中断",confirmInterrupt:"确认中断这项任务？已执行的操作不会撤销。",interruptError:"中断失败",interruptTerminal:"任务已结束"},
  en:{title:"Tasks",all:"All",active:"Active",history:"History",running:"Running",queued:"Queued",waiting:"Awaiting input",completed:"Completed",failed:"Failed",interrupted:"Interrupted",resolved:"Resolved",unknown:"Unknown",legacy:"Legacy",empty:"No matching tasks",loading:"Loading…",error:"Could not load tasks. Refresh to retry.",back:"Back to tasks",previous:"Previous",next:"Next",received:"Received",started:"Started",finished:"Finished",duration:"Elapsed",directory:"Working directory",instruction:"Instruction",result:"Result",reason:"Reason",timeline:"Task timeline",ack:"Receipt",progress:"Progress",mailResult:"Result email",delivery:"Mail delivery",sent:"SMTP accepted",sending:"Pending delivery",failedMail:"Delivery failed",cancelledMail:"Cancelled",attempts:"Attempts",related:"Other tasks in this session",latest:"Latest",raw:"Expand email body",unavailable:"No result yet",noSubject:"No subject",select:"Select a task to view details",newTask:"Continuing creates a new task number",noData:"Legacy timestamp unknown",interrupt:"Interrupt task",interrupting:"Interrupt requested",confirmInterrupt:"Interrupt this task? Prior actions will not be undone.",interruptError:"Could not interrupt",interruptTerminal:"Task already ended"}
};
type T=typeof copy["en"];
const time=(n:number|null,lang:Lang)=>n===null?"—":new Date(n*1000).toLocaleString(lang,{month:"2-digit",day:"2-digit",hour:"2-digit",minute:"2-digit",second:"2-digit",hour12:false});
function elapsed(task:Task,now:number):string{
  if(task.started_at===null)return "—";
  const end=task.completed_at??(task.state==="running"?now:null);
  if(end===null)return "—";
  const seconds=Math.max(0,end-task.started_at);
  return seconds>=60?Math.floor(seconds/60)+"m "+seconds%60+"s":seconds+"s";
}
function number(task:Task,t:T){return task.number===null?t.legacy:`T${task.number}`;}
function sessionNumber(task:Task,t:T){
  const label=task.session_number===null?"":`S${task.session_number}`;
  return task.mailbox?label||t.legacy:[t.legacy,label].filter(Boolean).join(" ");
}
function state(task:Task,t:T){switch(task.state){
  case "queued":return t.queued;case "running":return t.running;case "awaiting_directory":return t.waiting;
  case "completed":return t.completed;case "failed":return t.failed;case "interrupted":return t.interrupted;
  case "resolved":return t.resolved;default:return t.unknown;
}}
function delivery(value:string|null,t:T){switch(value){case"sent":return t.sent;case"queued":case"sending":return t.sending;case"failed":return t.failedMail;case"cancelled":return t.cancelledMail;default:return t.unknown;}}
function clean(body:string){return body.replace(/^EMA-Message:[^\r\n]*(?:\r?\n)+\s*/i,"").replace(/\r?\n\r?\n------\r?\nEMA-Message: v=1;[^\r\n]*\s*$/,"");}
// Local upstream product marks; see THIRD_PARTY_NOTICES.md for exact sources.
const agentIcons: Record<string,string>={
  pi:"pi",codex:"codex",cc:"claude",claude:"claude",opencode:"opencode",
  gemini:"gemini",omp:"omp",hermes:"hermes",openclaw:"openclaw",
};
function AgentIcon({agent}:{agent:string}){
  const key=agent.trim().toLowerCase();
  const icon=Object.prototype.hasOwnProperty.call(agentIcons,key)?agentIcons[key]:null;
  return icon?<img className="task-agent-icon" src={"/agent-icons/"+icon+".svg"} alt="" aria-hidden="true" decoding="async"/>:
    <Terminal className="task-agent-icon task-agent-generic" size={14} aria-hidden="true"/>;
}
function Markdown({body}:{body:string}){
  // Do not load external images from task/email contents automatically.
  return <div className="history-markdown"><ReactMarkdown remarkPlugins={[remarkBreaks,remarkGfm]} components={{img:({alt})=><span>{alt||"[image]"}</span>}}>{clean(body)}</ReactMarkdown></div>;
}
function SessionTasks({group,search,filter,refresh,selected,choose,language,now}:{
  group:Group; search:string; filter:string; refresh:number; selected:string|null;
  choose:(id:string)=>void; language:Lang; now:number;
}){
  const t=copy[language];
  const [page,setPage]=useState(0);
  const [rows,setRows]=useState<Task[]|null>(null);
  const [error,setError]=useState(false);
  const anchorTask=group.latest.id;
  useEffect(()=>{
    let current=true;
    invoke<Task[]>("get_session_tasks",{anchorTask,search,filter,offset:page*50})
      .then(value=>{if(current){setRows(value);setError(false)}})
      .catch(()=>{if(current)setError(true)});
    return()=>{current=false};
  },[anchorTask,search,filter,page,refresh]);
  const move=(delta:number)=>{setRows(null);setPage(p=>p+delta)};
  return <div className="session-tasks">
    {error&&<p className="history-error" role="status">{t.error}</p>}
    {!rows&&!error&&<p className="history-message">{t.loading}</p>}
    {rows?.slice(0,50).map(task=>
      <button type="button" key={task.id} className={`history-row task-row ${selected===task.id?"selected":""}`}
        aria-pressed={selected===task.id} onClick={()=>choose(task.id)}>
        <span className="task-row-main"><span className="task-number">{number(task,t)}</span><strong>{task.subject||t.noSubject}</strong><span className={`task-status ${task.state}`}>{state(task,t)}</span></span>
        <span className="history-row-bottom"><span>{elapsed(task,now)}</span><time>{time(task.created_at,language)}</time></span>
      </button>)}
    {(page>0||(rows?.length??0)>50)&&<div className="history-pagination">
      <button className="btn btn-ghost btn-xs" type="button" disabled={!page} onClick={()=>move(-1)}>{t.previous}</button>
      <span>{page+1}</span>
      <button className="btn btn-ghost btn-xs" type="button" disabled={(rows?.length??0)<=50} onClick={()=>move(1)}>{t.next}</button>
    </div>}
  </div>;
}
export default function TaskHistory({language,search,version}:{language:Lang;search:string;version:number}){
  const t=copy[language];
  const [page,setPage]=useState(0),[filter,setFilter]=useState("all"),[data,setData]=useState<Page>(empty);
  const [expanded,setExpanded]=useState<Set<string>>(()=>new Set());
  const [selected,setSelected]=useState<string|null>(null),[detail,setDetail]=useState<Detail|null>(null);
  const [tick,setTick]=useState(0),[replyVersion,setReplyVersion]=useState(0),[loaded,setLoaded]=useState(false);
  const [listError,setListError]=useState(false),[detailError,setDetailError]=useState(false);
  const [interrupting,setInterrupting]=useState<string|null>(null),[interruptError,setInterruptError]=useState<{id:string;message:string}|null>(null);
  const interrupt=async(id:string)=>{
    if(!window.confirm(t.confirmInterrupt))return;
    setInterrupting(id);setInterruptError(null);
    try{
      const result=await invoke<string>("interrupt_task",{taskId:id});
      if(result==="terminal")setInterruptError({id,message:t.interruptTerminal});
      if(result!=="requested")setInterrupting(x=>x===id?null:x);
      setReplyVersion(x=>x+1);
    }catch(error){
      setInterruptError({id,message:t.interruptError+": "+String(error)});
      setInterrupting(x=>x===id?null:x);
    }
  };
  useEffect(()=>{const timer=window.setInterval(()=>setTick(v=>v+1),3000);return()=>window.clearInterval(timer)},[]);
  useEffect(()=>{setPage(0);setExpanded(new Set())},[search,filter]);
  useEffect(()=>{
    let current=true;
    const timer=window.setTimeout(()=>{
      invoke<Page>("get_task_list",{search,filter,offset:page*50})
        .then(value=>{if(current){setData(value);setLoaded(true);setListError(false)}})
        .catch(()=>{if(current){setListError(true);setLoaded(true)}});
    },100);
    return()=>{current=false;window.clearTimeout(timer)};
  },[search,filter,page,version,tick,replyVersion]);
  useEffect(()=>{
    let current=true;
    if(!selected){setDetail(null);return;}
    invoke<Detail|null>("get_task_detail",{taskId:selected}).then(value=>{
      if(current){setDetail(value);setDetailError(!value)}
    }).catch(()=>{if(current)setDetailError(true)});
    return()=>{current=false};
  },[selected,tick,version,replyVersion]);
  const choose=(id:string)=>{setSelected(id);setDetailError(false)};
  useEffect(()=>{
    if(detail&&detail.task.id===interrupting && detail.task.state!=="running"&&detail.task.state!=="queued"&&detail.task.state!=="awaiting_directory")setInterrupting(null);
  },[detail,interrupting]);
  const now=Math.floor(Date.now()/1000);
  // Keep selected detail mounted even when the task changes filter/page on refresh.
  const shown=detail?.task.id===selected?detail:null;
  const counts=[["running",t.running,data.counts.running],["queued",t.queued,data.counts.queued],["awaiting_directory",t.waiting,data.counts.waiting],["completed",t.completed,data.counts.completed],["failed",t.failed+" / "+t.interrupted,data.counts.failed+data.counts.interrupted]] as const;
  const timeline=shown?[
    {key:"instruction",kind:t.instruction,at:shown.task.created_at,rank:0,body:shown.instruction,mail:null as EventMail|null},
    ...shown.steer_events.map(event=>({key:event.request_id+event.state,
      kind:steerState(event.state,language),at:event.created_at,rank:3,body:"",mail:null,requestId:event.request_id})),
    ...shown.mail.map(m=>({key:m.record_id,kind:m.kind==="progress"?t.progress:m.kind==="result"?t.mailResult:t.ack,at:m.created_at,rank:m.kind==="progress"?3:m.kind==="result"?5:1,body:m.body,mail:m})),
    ...(shown.task.started_at!==null?[{key:"start",kind:t.started,at:shown.task.started_at,rank:2,body:"",mail:null}]:[]),
    ...(shown.task.completed_at!==null?[{key:"finish",kind:t.finished+" · "+state(shown.task,t),at:shown.task.completed_at,rank:4,body:"",mail:null}]:[])
  ].sort((a,b)=>(a.at??Number.MAX_SAFE_INTEGER)-(b.at??Number.MAX_SAFE_INTEGER)||a.rank-b.rank):[];
  return <section className="history-page task-page" aria-label={t.title}>
    <div className="task-tools">
      <div className="task-filters" aria-label={t.title}>{([["all",t.all],["active",t.active],["history",t.history]] as const).map(([id,label])=><button type="button" className="btn btn-ghost btn-xs" key={id} aria-pressed={filter===id} onClick={()=>setFilter(id)}>{label}</button>)}</div>
      <div className="task-counts">{counts.map(([id,label,value])=><button type="button" className="task-count" key={id} aria-pressed={filter===id} onClick={()=>setFilter(id)}>{label} <b>{value}</b></button>)}</div>
    </div>
    {listError&&<p className="history-error" role="status">{t.error}</p>}
    {!loaded&&<p className="history-message">{t.loading}</p>}
    {loaded&&!data.groups.length&&!listError&&!selected&&<p className="history-message">{t.empty}</p>}
    <div className={"history-layout "+(selected?"reading":"")}>
      <div className="history-list" aria-label={t.title}>{data.groups.map(group=>{
        const task=group.latest;
        const key=JSON.stringify([task.mailbox,task.session_id]);
        const open=expanded.has(key);
        return <section className="task-session" key={key}>
          <button type="button" className="history-row task-row session-heading" aria-expanded={open} onClick={()=>setExpanded(values=>{
            const next=new Set(values);
            if(next.has(key))next.delete(key);else next.add(key);
            return next;
          })}>
            <span className="task-row-main"><span className="session-chevron" aria-hidden="true">{open?"▾":"▸"}</span><span className="task-number">{sessionNumber(task,t)}</span><strong>{group.subject||t.noSubject}</strong></span>
            <span className="history-row-bottom"><span className="history-address"><AgentIcon agent={task.agent}/>{task.agent.toUpperCase()}</span><span className={`task-status ${task.state}`}>{t.latest} {number(task,t)} · {state(task,t)}</span></span>
          </button>
          {open&&<SessionTasks key={JSON.stringify([search,filter])} group={group} search={search} filter={filter}
            refresh={tick+version+replyVersion} selected={selected} choose={choose} language={language} now={now}/>}
        </section>;
      })}</div>
      {selected&&<article className="history-detail task-detail" aria-label={t.title}>
        <button type="button" className="btn btn-ghost detail-back" onClick={()=>setSelected(null)}><ArrowLeft size={16}/>{t.back}</button>
        {detailError?<p className="history-error">{t.error}</p>:!shown?<p className="history-message">{t.loading}</p>:<>
          <div className="task-detail-header"><span className="task-number">{sessionNumber(shown.task,t)} · {number(shown.task,t)} · <AgentIcon agent={shown.task.agent}/>{shown.task.agent.toUpperCase()}</span><span className={"task-status "+shown.task.state}>{state(shown.task,t)}</span></div>
          <h2>{shown.task.subject||t.noSubject}</h2>
          {!!shown.task.mailbox&&["queued","running","awaiting_directory"].includes(shown.task.state)&&
            <button className="btn btn-sm btn-outline btn-error" type="button" disabled={interrupting===shown.task.id} onClick={()=>void interrupt(shown.task.id)}>{interrupting===shown.task.id?t.interrupting:t.interrupt}</button>}
          <TaskSteer key={shown.task.id} id={shown.task.id} available={shown.can_steer}
            target={sessionNumber(shown.task,t)+" · "+number(shown.task,t)} language={language}
            onSubmitted={()=>setReplyVersion(x=>x+1)}/>
          {interruptError?.id===shown.task.id&&<p className="history-error" role="status">{interruptError.message}</p>}
          <div className="task-times"><span>{t.received}: {time(shown.task.created_at,language)}</span><span>{t.started}: {time(shown.task.started_at,language)}</span><span>{t.finished}: {time(shown.task.completed_at,language)}</span><span>{t.duration}: {elapsed(shown.task,now)}</span></div>
          {shown.task.cwd&&<p className="task-directory">{t.directory}: {shown.task.cwd}</p>}
          <p className="task-directory">{t.delivery}: {delivery(shown.task.result_delivery,t)}</p>
          {shown.result!==null?<section className="task-result"><h3>{shown.task.state==="failed"?t.reason:t.result}</h3><Markdown body={shown.result}/></section>:<p className="task-directory">{t.unavailable}</p>}
          <h3 className="task-section-title">{t.timeline}</h3>
          <div className="task-timeline">{timeline.map(event=><div className="task-event" key={event.key}>
            <div className="task-event-heading"><strong>{event.kind}</strong><time>{event.at===null?t.noData:time(event.at,language)}</time></div>
            {"requestId" in event&&<div className="task-directory">{language==="zh-CN"?"插话 · 请求 ID":"Steer · Request ID"} {event.requestId}</div>}
            {event.mail&&<div className="task-directory">{t.delivery}: {delivery(event.mail.state,t)} · {t.attempts}: {event.mail.attempts}{event.mail.sent_at!==null?" · "+time(event.mail.sent_at,language):""}</div>}
            {event.body&&<details><summary>{event.mail?t.raw:t.instruction}</summary><Markdown body={event.body}/></details>}
          </div>)}</div>
          {shown.reply_record_id&&<><p className="task-directory">{t.newTask}</p><AgentReply afterTask recordId={shown.reply_record_id} language={language} version={version+replyVersion} onSubmitted={()=>setReplyVersion(x=>x+1)}/></>}
          {!!shown.related.length&&<section><h3 className="task-section-title">{t.related}</h3>{shown.related.map(r=><button className="history-row" key={r.id} onClick={()=>choose(r.id)}><span className="task-row-main"><span className="task-number">{number(r,t)}</span><strong>{r.subject||t.noSubject}</strong><span className={"task-status "+r.state}>{state(r,t)}</span></span></button>)}</section>}
        </>}
      </article>}
    </div>
    <div className="history-pagination"><button className="btn btn-ghost btn-sm" disabled={page===0} onClick={()=>setPage(x=>x-1)}>{t.previous}</button><span>{page+1}</span><button className="btn btn-ghost btn-sm" disabled={!data.has_more} onClick={()=>setPage(x=>x+1)}>{t.next}</button></div>
  </section>
}
