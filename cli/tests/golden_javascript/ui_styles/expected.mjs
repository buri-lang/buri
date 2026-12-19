const $k0=[1200n,'lay-col'];
const $k1=[4000n,'p-r1'];
const $k2=[3400n,'gap-8'];
const $k3=[4002n,'md_p-r2'];
const $k4=[3402n,'md_gap-16'];
const $k5=[5403n,'lg_maxw-r64'];
const $k6=[7406n,'sm_hover_r-4'];
const $k7=[$k0,$k1,$k2,$k3,$k4,$k5,$k6];
const $k8=[$k7];
const $k9=[5,$k8];
const $k10=[$k9];
const $k11=[1200n,'lay-row'];
const $k12=[4200n,'px-r0_5'];
const $k13=[7400n,'r-6'];
const $k14=[6200n,'bg-f0f0f5'];
const $k15=[6400n,'fg-18181b'];
const $k16=[6205n,'hover_bg-18181b'];
const $k17=[6405n,'hover_fg-f0f0f5'];
const $k18=[$k11,$k12,$k13,$k14,$k15,$k16,$k17];
const $k19=[$k18];
const $k20=[5,$k19];
const $k21=[$k20];
const $k22=[2400n,'grow-1'];
const $k23=[$k11,$k12,$k22];
const $k24=[$k23];
const $k25=[5,$k24];
const $k26=[$k25];
const $k27=[$k26,[],void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0];
const $k29=[2600n,'shrink-0'];
const $k30=[$k29];
const $k31=[$k30];
const $k32=[5,$k31];
const $k33=[0,false];
const $k34=[void 0,void 0];
const $k35=[$k22];
const $k36=[$k35];
const $k37=[5,$k36];
const $k38=[$k37];
const $k39=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
const $k40=[void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0];
$ui_sheet='*,*::before,*::after{box-sizing:border-box}\n*,*::before,*::after{border-width:0}\n*{overflow-wrap:break-word}\n:where(body){margin:0}\n:where(div,nav,main,header,footer,aside,article,search,ul,li,hr,form,a,button){display:flex;flex-direction:column}\n:where(h1,h2,h3,h4,h5,h6){font-size:inherit;font-weight:inherit;margin:0}\n.lay-col{display:flex;flex-direction:column}\n.lay-row{display:flex;flex-direction:row}\n.grow-1{flex-grow:1}\n.shrink-0{flex-shrink:0}\n.gap-8{gap:8px}\n.p-r1{padding:1rem}\n.px-r0_5{padding-inline:0.5rem}\n.w-var{width:var(--buri-w)}\n.h-var{height:var(--buri-h)}\n.bg-f0f0f5{background-color:rgb(240,240,245)}\n.hover_bg-18181b:hover{background-color:rgb(24,24,27)}\n.fg-18181b{color:rgb(24,24,27)}\n.hover_fg-f0f0f5:hover{color:rgb(240,240,245)}\n.r-6{border-radius:6px}\n@media (min-width:40rem){\n.sm_hover_r-4:hover{border-radius:4px}\n}\n@media (min-width:48rem){\n.md_gap-16{gap:16px}\n.md_p-r2{padding:2rem}\n}\n@media (min-width:64rem){\n.lg_maxw-r64{max-width:64rem}\n}\n';
$tree_declare_hook=$tree_declare;
function __cmd_x_main_buri$main$withHost(host_0){
  const ctx_1=[host_0[0],host_0[1],host_0[11],host_0[10]];
  const self_4=$host_HostStdout_println(ctx_1[1],'styled');
  let $t1;
  if(self_4[0]===0){
    $t1=0;
  }else if(self_4[0]===1){
    $t1=0;
  }else{
    $abort('no arm matched');
  }
  const config_8=[[0,'one'],void 0,void 0];
  let $t3;
  const $t4=config_8[1];
  if($t4!==void 0){
    const styles_10=$fromShared(config_8,config_8[2]);
    let $t5;
    if(styles_10!==void 0){
      $t5=styles_10;
    }else if(styles_10===void 0){
      $t5=[];
    }else{
      $abort('no arm matched');
    }
    $t3=[[2,$t4,$t5,config_8[0]]];
  }else if($t4===void 0){
    $t3=[[1,config_8[0]]];
  }else{
    $abort('no arm matched');
  }
  const $t9=ui_node$stack$npfqdy([$k21,[$t3],void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0]);
  const $t10=ui_node$stack$npfqdy($k27);
  let $t7;
  const $t8=void 0;
  if($t8!==void 0){
    $t7=[[3,[[24,$t8],[25,$t8],$k32],[],$k33,false,$k34,ui_node$noEvents$npfqdy()]];
  }else if($t8===void 0){
    $t7=[[3,$k38,[],$k33,false,$k34,ui_node$noEvents$npfqdy()]];
  }else{
    $abort('no arm matched');
  }
  return $ui_node_mount(ctx_1,ui_node$stack$npfqdy([$k10,[$t9,$t10,$t7],void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0]),[]);
}
function __cmd_x_main_buri$main(){
  return __cmd_x_main_buri$main$withHost($k39);
}
function ui_node$stack$npfqdy(config_0){
  const events_1=[config_0[8],config_0[9],config_0[10],config_0[11],config_0[12],config_0[13],config_0[14],config_0[15],config_0[16],config_0[17],config_0[18]];
  let $t1;
  const $t2=config_0[4];
  if($t2!==void 0){
    $t1=$t2;
  }else if($t2===void 0){
    $t1=$k33;
  }else{
    $abort('no arm matched');
  }
  const current_2=$t1;
  const focus_3=[config_0[6],config_0[7]];
  const $t3=config_0[2];
  if($t3!==void 0){
    return [[4,$t3,$share(config_0[0]),$share(config_0[1]),current_2,config_0[3],focus_3,events_1]];
  }else if($t3===void 0){
    let $t4;
    const $t5=config_0[5];
    if($t5!==void 0){
      $t4=$t5;
    }else if($t5===void 0){
      $t4=false;
    }else{
      $abort('no arm matched');
    }
    const decorative_6=$t4;
    return [[3,$fromShared(config_0,config_0[0]),$fromShared(config_0,config_0[1]),current_2,decorative_6,focus_3,events_1]];
  }else{
    $abort('no arm matched');
  }
}
function ui_node$noEvents$npfqdy(){
  return $k40;
}
const $buri$program={main:async ()=>{
  const $r=await __cmd_x_main_buri$main();
  $host.flush();
  return void $crossThrow($r);
}};
const $buri$ui={signal:(v)=>$host_HostUi_signal(null,v),write:(id,v)=>{$host_HostUi_write(null,id,v)}};
var $buri$host;
const $buri$platform = await (async () => {
$buri$host = () => ({ HostLocation: HostLocation, IndexedDb: IndexedDb, SystemClipboard: SystemClipboard, LocalClock: LocalClock });
// web's entry adapter. It starts the page's `main` when the module loads,
// implements `HostLocation`, the address bar, over the browser's own
// `location` and `history`, `IndexedDb`, under `HostStorage`, over
// `indexedDB`, and `SystemClipboard`, under `HostClipboard`, over
// `navigator.clipboard`.
//
// A JavaScript host that is not a browser has neither, so each is asked for
// before it is used: the page still runs to its first paint under bun, at `/`,
// with nowhere to push an address.
const { main } = $buri$program;
const { signal, write } = $buri$ui;

// The signal holding the path, made on first ask so a page that never routes
// registers nothing, and written from `popstate`, which is what the browser
// fires when the reader goes back or forward.
let address;

function current() {
  if (typeof location === "undefined" || location === null) return "/";
  return location.pathname || "/";
}

function hasHistory() {
  return typeof history !== "undefined" && history !== null;
}

// The window's scroll offset, made on first ask like `address`, from where the
// window is, so a position the browser restored is there, and written on every
// `scroll`.
let offset;

function scrolled() {
  return typeof scrollX === "number" ? [scrollX, scrollY] : [0, 0];
}

// The window scrolled to `x` and `y`, instantly whatever the page's
// `scroll-behavior` says.
function scroll(x, y) {
  if (typeof scrollTo === "function") scrollTo({ left: x, top: y, behavior: "instant" });
}

// `ui/web`'s `navigate` and `replace` call `push` or `replace` and then write
// the signal themselves, so the graph and the address bar move together
// however the address was reached. `back` leaves the write to `popstate`.
//
// `push` opens the new entry at the top, as a document load does. The browser
// keeps the scroll of the entry left, and Back and Forward restore it.
const HostLocation = {
  path: (self) => {
    if (address === undefined) {
      address = signal(current());
      if (typeof addEventListener === "function") {
        addEventListener("popstate", () => write(address, current()));
      }
    }
    return address;
  },
  push: (self, path) => {
    if (hasHistory()) history.pushState({}, "", path);
    scroll(0, 0);
  },
  replace: (self, path) => {
    if (hasHistory()) history.replaceState({}, "", path);
  },
  back: (self) => {
    if (hasHistory()) history.back();
  },
  scrollTo: (self, x, y) => scroll(x, y),
  scrollOffset: (self) => {
    if (offset === undefined) {
      offset = signal(scrolled());
      if (typeof addEventListener === "function") {
        addEventListener("scroll", () => write(offset, scrolled()));
      }
    }
    return offset;
  },
  baseUrl: (self) => globalThis.document?.baseURI ?? "http://localhost/",
};

// `SystemClipboard`, behind `HostClipboard`. `writeText` is called before
// anything waits, inside the press that asked, as a browser requires.
const SystemClipboard = {
  writeText: async (self, text) => {
    const clipboard = globalThis.navigator?.clipboard;
    if (typeof clipboard?.writeText !== "function") throw new Error("unsupported");
    try {
      await clipboard.writeText(text);
    } catch {
      throw new Error("denied");
    }
  },
};

// `LocalClock`, behind `HostTimeZone`: minutes ahead of UTC at an instant,
// by the browser's own time zone rules.
const LocalClock = {
  offsetMinutes: (self, millis) => BigInt(-new Date(Number(millis)).getTimezoneOffset()),
};

// `IndexedDb`, the store behind `HostStorage`: one object store, `values`, in
// a database named `buri`. Every method answers a promise, which the program
// awaits, and a failure throws the browser's reason. A full quota throws
// exactly `QuotaExceededError`, which `platform.buri` tells apart from a refusal.
let opened;

function database() {
  opened ??= new Promise((resolve, reject) => {
    if (typeof indexedDB === "undefined" || indexedDB === null) {
      throw new Error("this browser has no IndexedDB");
    }
    const request = indexedDB.open("buri", 1);
    request.onupgradeneeded = () => request.result.createObjectStore("values");
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  return opened;
}

function reason(e) {
  if (e && e.name === "QuotaExceededError") return new Error("QuotaExceededError");
  return new Error((e && (e.message || e.name)) || String(e));
}

// One request in a transaction of its own, answering its result once the
// transaction commits: a quota is only enforced at the commit.
async function transact(mode, act) {
  try {
    const db = await database();
    return await new Promise((resolve, reject) => {
      const tx = db.transaction("values", mode);
      const request = act(tx.objectStore("values"));
      tx.oncomplete = () => resolve(request.result);
      tx.onabort = () => reject(request.error ?? tx.error);
    });
  } catch (e) {
    throw reason(e);
  }
}

// The keys starting with `prefix`: from `prefix` up to the first string past
// every one of them, or every key for an empty prefix.
function startingWith(prefix) {
  for (let i = prefix.length - 1; i >= 0; i--) {
    const c = prefix.charCodeAt(i);
    if (c < 0xffff) {
      return IDBKeyRange.bound(prefix, prefix.slice(0, i) + String.fromCharCode(c + 1), false, true);
    }
  }
  return undefined;
}

const IndexedDb = {
  get: async (self, key) => transact("readonly", (store) => store.get(key)),
  put: async (self, key, value) => transact("readwrite", (store) => store.put(value, key)),
  delete: async (self, key) => transact("readwrite", (store) => store.delete(key)),
  keys: async (self, prefix) => transact("readonly", (store) => store.getAllKeys(startingWith(prefix))),
};

// `.Err(msg)` arrives as a thrown `Error`, and the message goes to the console.
// Under a host with a process, such as bun, the process exits 1. An abort, or
// running out of stack, says `abort: ` first and exits 70, as on every backend.
await main().catch((e) => {
  const stack = e instanceof RangeError && /call stack|recursion/i.test(e.message);
  const abort = stack || (e && e.$buri === true);
  const message = stack ? "stack exhausted" : e && e.message ? e.message : String(e);
  console.error((abort ? "abort: " : "") + message);
  if (typeof process !== "undefined") process.exitCode = abort ? 70 : 1;
});
return { "HostLocation": HostLocation, "SystemClipboard": SystemClipboard, "LocalClock": LocalClock, "IndexedDb": IndexedDb };
})();
