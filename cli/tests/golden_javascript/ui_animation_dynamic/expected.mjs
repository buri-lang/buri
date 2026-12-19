const $k0=[4800n,'w-20'];
const $k1=[$k0];
const $k2=[$k1];
const $k3=[5,$k2];
const $k4=[5000n,'h-20'];
const $k5=[$k4];
const $k6=[$k5];
const $k7=[5,$k6];
const $k8=[0,false];
const $k9=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
$ui_sheet='*,*::before,*::after{box-sizing:border-box}\n*,*::before,*::after{border-width:0}\n*{overflow-wrap:break-word}\n:where(body){margin:0}\n:where(div,nav,main,header,footer,aside,article,search,ul,li,hr,form,a,button){display:flex;flex-direction:column}\n@keyframes buri-pulse{50%{opacity:0.5}}\n@keyframes buri-spin{to{rotate:360deg}}\n.w-20{width:20px}\n.h-20{height:20px}\n@media (prefers-reduced-motion:no-preference){.anim-var{animation:var(--buri-anim)}}\n';
$tree_declare_hook=$tree_motion();
function __cmd_x_main_buri$main$withHost(host_0){
  const ctx_1=[host_0[0],host_0[1],host_0[11],host_0[10]];
  const busy_2=[$host_HostUi_signal(ctx_1[3],true)];
  const self_7=$host_HostStdout_println(ctx_1[1],'busy');
  let $t1;
  if(self_7[0]===0){
    $t1=0;
  }else if(self_7[0]===1){
    $t1=0;
  }else{
    $abort('no arm matched');
  }
  const config_12=[[$k3,$k7,[62,$host_HostWatch_read(ctx_1[2],busy_2[0])?1:0]],[],void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0];
  const events_13=[config_12[8],config_12[9],config_12[10],config_12[11],config_12[12],config_12[13],config_12[14],config_12[15],config_12[16],config_12[17],config_12[18]];
  let $t3;
  const $t4=config_12[4];
  if($t4!==void 0){
    $t3=$t4;
  }else if($t4===void 0){
    $t3=$k8;
  }else{
    $abort('no arm matched');
  }
  const current_14=$t3;
  const focus_15=[config_12[6],config_12[7]];
  let $t5;
  const $t6=config_12[2];
  if($t6!==void 0){
    $t5=[[4,$t6,$share(config_12[0]),$share(config_12[1]),current_14,config_12[3],focus_15,events_13]];
  }else if($t6===void 0){
    let $t7;
    const $t8=config_12[5];
    if($t8!==void 0){
      $t7=$t8;
    }else if($t8===void 0){
      $t7=false;
    }else{
      $abort('no arm matched');
    }
    const decorative_18=$t7;
    $t5=[[3,$fromShared(config_12,config_12[0]),$fromShared(config_12,config_12[1]),current_14,decorative_18,focus_15,events_13]];
  }else{
    $abort('no arm matched');
  }
  return $ui_node_mount(ctx_1,$t5,[]);
}
function __cmd_x_main_buri$main(){
  return __cmd_x_main_buri$main$withHost($k9);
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
