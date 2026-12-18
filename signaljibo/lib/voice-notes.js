// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var fs=require('fs'), spawn=require('child_process').spawn;
var RATE=48000,MAX_SECONDS=30,MAX_BYTES=RATE*2*MAX_SECONDS,COMMAND='/usr/bin/arecord';
function available(){try{return fs.existsSync(COMMAND)&&!!require.resolve('../vendor/signal-lame');}catch(_){return false;}}
function encode(pcm,initialize){
    var module=(initialize||require('../vendor/signal-lame'))();
    var input=new Float32Array(module.HEAPU8.buffer,module.HEAPU8.byteOffset+module._wrapper_get_in(),module._wrapper_get_max_input_size());
    var output=module.HEAPU8.subarray(module._wrapper_get_out()),encoder=module._wrapper_init(7,RATE,90),chunks=[];
    if(!encoder)throw Error('MP3 encoder unavailable');
    function chunk(size){if(size<0||size>output.length)throw Error('MP3 encoding failed');if(size)chunks.push(Buffer.from(output.subarray(0,size)));}
    try{
        var samples=Math.floor(pcm.length/2);
        for(var offset=0;offset<samples;offset+=input.length){
            var size=Math.min(input.length,samples-offset);
            for(var i=0;i<size;i++)input[i]=pcm.readInt16LE((offset+i)*2)/32768;
            chunk(module._wrapper_encode(encoder,size));
        }
        chunk(module._wrapper_flush(encoder));
        var audio=Buffer.concat(chunks),tagSize=module._wrapper_get_lametag_frame(encoder);
        if(tagSize<0||tagSize>audio.length)throw Error('Invalid MP3 duration tag');
        Buffer.from(output.subarray(0,tagSize)).copy(audio,0);
        return {data:audio,type:'audio/mpeg',duration:samples/RATE};
    }finally{module._wrapper_close(encoder);}
}
function capture(jibo,options){
    options=options||{};
    function privateMode(){return !!(jibo.privacyController&&jibo.privacyController.enabled);}
    if(privateMode())throw Error('Turn off privacy mode to record a voice message');
    if(!options.spawn&&!available())throw Error('Voice recording unavailable on this Jibo');
    var child,ended=false,stopping=false,finished=false,chunks=[],bytes=0,deadline=null,privacyTimer=null,killTimer=null,resolve,reject;
    var promise=new Promise(function(ok,fail){resolve=ok;reject=fail;});
    function cleanup(){clearTimeout(deadline);clearInterval(privacyTimer);clearTimeout(killTimer);}
    function fail(error){
        if(finished)return;finished=true;cleanup();chunks=[];
        if(child&&!ended){child.kill();killTimer=setTimeout(function(){if(!ended)child.kill('SIGKILL');},1000);}
        reject(error);
    }
    function stop(){
        if(finished||stopping)return;stopping=true;clearTimeout(deadline);clearInterval(privacyTimer);
        if(child&&!ended){child.kill();killTimer=setTimeout(function(){if(!ended){child.kill('SIGKILL');fail(Error('Microphone could not stop'));}},1500);}
    }
    try{
        child=(options.spawn||spawn)(COMMAND,['-D','default','-f','S16_LE','-r',String(RATE),'-c','1','-t','raw','-q','--period-time=10000','--buffer-time=100000','-'],{stdio:['ignore','pipe','pipe']});
        child.stderr.on('data',function(){});
        child.stdout.on('data',function(buffer){
            if(finished||stopping)return;if(privateMode()){fail(Error('Privacy mode enabled'));return;}
            var remaining=MAX_BYTES-bytes;if(remaining>0){var part=buffer.slice(0,remaining);chunks.push(part);bytes+=part.length;}
            if(bytes>=MAX_BYTES)stop();
        });
        child.on('error',function(){fail(Error('Could not open microphone'));});
        child.on('close',function(){
            ended=true;cleanup();if(finished)return;
            if(!stopping||privateMode()||bytes<RATE/2){fail(Error('Recording too short or microphone unavailable'));return;}
            try{var pcm=Buffer.concat(chunks);chunks=[];var preview=encode(pcm,options.initialize);finished=true;resolve(preview);}catch(error){fail(error);}
        });
        deadline=setTimeout(stop,MAX_SECONDS*1000);privacyTimer=setInterval(function(){if(privateMode())fail(Error('Privacy mode enabled'));},100);
    }catch(error){fail(error);}
    return {promise:promise,stop:stop,cancel:function(){fail(Error('Recording cancelled'));}};
}
module.exports={available:available,capture:capture,encode:encode};
