const $k0=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
const $k1=[0,0];
function __cmd_x_main_buri$main(){
  const text_3=String(__cmd_x_main_buri$walk(4n,true,false));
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
function __cmd_x_main_buri$walk(n_0,a_1,b_2){
  while(true){
    if(a_1){
      if(b_2){
        return $ovI64(n_0+1n,'cmd/x/main.buri:18:29');
      }else if(!b_2){
        return $ovI64(n_0+2n,'cmd/x/main.buri:19:30');
      }else{
        $abort('no arm matched');
      }
    }else if(!a_1){
      return $ovI64(n_0+3n,'cmd/x/main.buri:22:22');
    }else{
      $abort('no arm matched');
    }
  }
}
