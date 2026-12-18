// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var fs=require('fs'), path=require('path'), crypto=require('crypto');
var PhotoCamera=require('./photo-camera'), media=require('./media');
var directory=process.env.SIGNALJIBO_DATA_DIR||'/opt/jibo/Knowledge/signaljibo/account';
var MAX=16*1024*1024;
function supportedVideo(){
    return typeof document!=='undefined'&&typeof MediaRecorder!=='undefined'&&
        typeof document.createElement('canvas').captureStream==='function'&&
        (!MediaRecorder.isTypeSupported||MediaRecorder.isTypeSupported('video/webm;codecs=vp8'));
}
function capturePhoto(jibo){
    var camera=new PhotoCamera(jibo,{});
    return {promise:camera.takePhoto().then(function(data){return {data:data,type:'image/jpeg'};}),cancel:function(){camera.stop();}};
}
function captureVideo(jibo){
    if(!supportedVideo())throw Error('Video recording is unavailable on this Jibo');
    var camera=new PhotoCamera(jibo,{}), canvas=document.createElement('canvas'), recorder=null, stream=null, timer=null;
    var chunks=[], stopped=false, rejectPending, size=0;
    canvas.width=320;canvas.height=240;
    function cleanup(){
        clearTimeout(timer);camera.stop();
        if(stream)stream.getTracks().forEach(function(track){track.stop();});
    }
    var promise=new Promise(function(resolve,reject){
        rejectPending=reject;
        camera.on('frame',function(frame){
            if(stopped)return;
            media.draw(canvas,{width:320,height:240,format:'i420',data:frame.toString('base64')});
        });
        camera.on('failure',function(){cancel(Error('Camera stopped'));});
        camera.start().then(function(){
            if(stopped)return;
            stream=canvas.captureStream(5);recorder=new MediaRecorder(stream,{mimeType:'video/webm;codecs=vp8'});
            recorder.ondataavailable=function(event){
                if(stopped||!event.data.size)return;
                size+=event.data.size;
                if(size>MAX){cancel(Error('Video too large'));return;}
                chunks.push(event.data);
            };
            recorder.onerror=function(){cancel(Error('Video recording failed'));};
            recorder.onstop=function(){
                if(stopped)return;
                cleanup();stopped=true;
                var blob=new Blob(chunks,{type:'video/webm'}), reader=new FileReader();
                reader.onerror=function(){reject(Error('Could not read recording'));};
                reader.onload=function(){resolve({type:'video/webm',data:Buffer.from(new Uint8Array(reader.result))});};
                reader.readAsArrayBuffer(blob);
            };
            recorder.start(250);timer=setTimeout(function(){if(recorder.state==='recording')recorder.stop();},5000);
        }).catch(cancel);
    });
    function cancel(error){
        if(stopped)return;stopped=true;
        if(recorder&&recorder.state==='recording')recorder.stop();
        cleanup();rejectPending(error||Error('Recording cancelled'));
    }
    return {promise:promise,cancel:cancel};
}
function stage(data){
    if(!Buffer.isBuffer(data)||!data.length||data.length>MAX)throw Error('Attachment is too large');
    var name='attachment-out-'+crypto.randomBytes(16).toString('hex');
    fs.writeFileSync(path.join(directory,name),data,{flag:'wx',mode:0o600});
    return name;
}
function open(name){
    if(!/^attachment-view-[0-9a-f]{32}$/.test(name))throw Error('Invalid attachment file');
    var file=path.join(directory,name);
    try{
        var stat=fs.lstatSync(file);
        if(!stat.isFile()||!stat.size||stat.size>MAX)throw Error('Invalid attachment size');
        return fs.readFileSync(file);
    }finally{try{fs.unlinkSync(file);}catch(_){}}
}
function discard(name){if(/^attachment-out-[0-9a-f]{32}$/.test(name)){try{fs.unlinkSync(path.join(directory,name));}catch(_){}}}
module.exports={discard:discard,capturePhoto:capturePhoto,captureVideo:captureVideo,supportedVideo:supportedVideo,stage:stage,open:open};
