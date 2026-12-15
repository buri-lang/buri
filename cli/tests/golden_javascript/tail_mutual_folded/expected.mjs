const $k0=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
const $k1=[0,0];
function __cmd_x_main_buri$main(){
  const text_3=String(__cmd_x_main_buri$ping(4n))+' '+String(__cmd_x_main_buri$pong(5n));
  const self_4=$host_HostStdout_println($k0[1],text_3);
  let $t1;
  if(self_4[0]===0){
    $t1=0;
  }else if(self_4[0]===1){
    $t1=0;
  }else{
    $abort('no arm matched');
  }
  return $k1;
}
function __cmd_x_main_buri$ping(n_0){
  return $tc0(0,n_0);
}
function __cmd_x_main_buri$pong(n_0){
  return $tc0(1,n_0);
}
function $tc0($w,a0_0){
  while(true){
    switch($w){
      case 0:
        return $ovI64(a0_0+10n,'cmd/x/main.buri:12:51');
      case 1:
        return $ovI64(a0_0+20n,'cmd/x/main.buri:17:51');
    }
  }
}
