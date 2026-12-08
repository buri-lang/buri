const $k0=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
const $k1=[0,0];
function __cmd_x_main_buri$main(){
  const text_3=String(__cmd_x_main_buri$next(3n))+' '+String(__cmd_x_main_buri$next(41n));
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
function __cmd_x_main_buri$next(n_0){
  (x_1=>{
    const y_2=$ovI64(x_1+n_0,'cmd/x/main.buri:11:17');
    return $ovI64($ovI64(y_2*y_2,'cmd/x/main.buri:12:9')+y_2,'cmd/x/main.buri:12:9');
  });
  return $ovI64(n_0+1n,'cmd/x/main.buri:14:5');
}
