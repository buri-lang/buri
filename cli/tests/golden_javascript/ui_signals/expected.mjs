const $k0=[0,0];
const $k1=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
function __cmd_x_main_buri$main$withHost(host_0){
  const ctx_1=[host_0[0],host_0[1],host_0[11],host_0[10]];
  const count_2=[$host_HostUi_signal(ctx_1[3],0n)];
  const id_13=$host_HostUi_memo(ctx_1[3],s_3=>$ovI64($effect_Scope_read(s_3,count_2[0])*2n));
  const doubled_4=[2,scope_14=>$effect_Scope_read(scope_14,id_13)];
  const run_24=s_5=>{
    let $t1;
    if(doubled_4[0]===0){
      $t1=doubled_4[1];
    }else if(doubled_4[0]===1){
      $t1=$effect_Scope_read(s_5,doubled_4[1][0]);
    }else if(doubled_4[0]===2){
      $t1=doubled_4[1](s_5);
    }else{
      $abort('no arm matched');
    }
    return 0;
  };
  $host_HostUi_watch(ctx_1[3],run_24);
  const text_28='count '+String($host_HostWatch_read(ctx_1[2],count_2[0]));
  const self_29=$host_HostStdout_println(ctx_1[1],text_28);
  let $t3;
  if(self_29[0]===0){
    $t3=0;
  }else if(self_29[0]===1){
    $t3=0;
  }else{
    $abort('no arm matched');
  }
  $host_HostUi_write(ctx_1[3],count_2[0],(n_6=>$ovI64(n_6+1n))($host_HostUi_read(ctx_1[3],count_2[0])));
  const text_38='count '+String($host_HostWatch_read(ctx_1[2],count_2[0]));
  const self_39=$host_HostStdout_println(ctx_1[1],text_38);
  let $t5;
  if(self_39[0]===0){
    $t5=0;
  }else if(self_39[0]===1){
    $t5=0;
  }else{
    $abort('no arm matched');
  }
  $host_HostUi_write(ctx_1[3],count_2[0],20n);
  const text_48='count '+String($host_HostWatch_read(ctx_1[2],count_2[0]));
  const self_49=$host_HostStdout_println(ctx_1[1],text_48);
  let $t7;
  if(self_49[0]===0){
    $t7=0;
  }else if(self_49[0]===1){
    $t7=0;
  }else{
    $abort('no arm matched');
  }
  return $k0;
}
function __cmd_x_main_buri$main(){
  return __cmd_x_main_buri$main$withHost($k1);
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
