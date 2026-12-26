let $abort;
let $host_HostStdout_println;
let $str_format;
function $bind(m){
  $abort=m.$abort;
  $host_HostStdout_println=m.$host_HostStdout_println;
  $str_format=m.$str_format;
}
function __cmd_x_main_buri$report$rvjhys(ctx_0,n_1){
  const text_7='row '+('['+String(n_1)+']');
  const self_8=$host_HostStdout_println(ctx_0[1],text_7);
  if(self_8[0]===0){
    return 0;
  }
  if(self_8[0]===1){
    return 0;
  }
  $abort('no arm matched');
}
export{$bind,__cmd_x_main_buri$report$rvjhys};
