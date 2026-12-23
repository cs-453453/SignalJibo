// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var fs = require('fs');
var path = require('path');
var spawn = require('child_process').spawn;
var StringDecoder = require('string_decoder').StringDecoder;
var PhotoCamera = require('./photo-camera');

function binary(root) { return path.join(root,'bin','signaljibo-media'); }
function available(root) { try { return fs.statSync(binary(root)).isFile(); } catch (_) { return false; } }

function draw(canvas, message) {
    if (!canvas || message.width!==320 || message.height!==240) return false;
    var data=Buffer.from(message.data,'base64'), context=canvas.getContext('2d'), pixels=context.createImageData(320,240);
    if(message.format==='rgba'&&data.length===320*240*4) pixels.data.set(data);
    else if(message.format==='i420'&&data.length===320*240*3/2){
        var size=320*240;
        for(var y=0;y<240;y++)for(var x=0;x<320;x++){
            var at=y*320+x, uv=(y>>1)*160+(x>>1), c=data[at]-16,d=data[size+uv]-128,e=data[size+size/4+uv]-128;
            pixels.data[at*4]=(298*c+409*e+128)>>8;
            pixels.data[at*4+1]=(298*c-100*d-208*e+128)>>8;
            pixels.data[at*4+2]=(298*c+516*d+128)>>8;
            pixels.data[at*4+3]=255;
        }
    }else return false;
    context.putImageData(pixels,0,0);return true;
}

function start(root,jibo,setup,receive) {
    if(!available(root))throw Error('Video engine unavailable');
    if(jibo.privacyController&&jibo.privacyController.enabled)throw Error('Turn off privacy mode to make a call');
    var file=binary(root), command=file, args=[];
    if(!(fs.statSync(file).mode&64)){
        command='/lib/ld-linux-armhf.so.3';args=['--library-path',path.dirname(file),file];
    }
    var child=spawn(command,args,{stdio:['pipe','pipe','pipe'],env:{PATH:'/usr/bin:/bin',LANG:'C'}});
    var closed=false, camera=null, buffer='', decoder=new StringDecoder('utf8'), killTimer=null;
    function send(value){
        if(!closed&&child.stdin.writable)child.stdin.write(JSON.stringify(value)+'\n');
    }
    function stopCamera(){if(camera){camera.stop();camera=null;}}
    function close(){
        if(closed)return;
        stopCamera();send({command:'close'});closed=true;
        killTimer=setTimeout(function(){child.kill();},1500);
    }
    function fail(message){if(!closed){receive({event:'error',message:message});close();}}
    function startCamera(){
        if(closed||camera)return;
        camera=new PhotoCamera(jibo,{});
        var startedCamera=camera;
        camera.on('frame',function(frame){
            if(camera===startedCamera&&!closed&&child.stdin.writable&&(!child.stdin._writableState||child.stdin._writableState.length<320*240*2))
                send({command:'frame',width:320,height:240,data:frame.toString('base64')});
        });
        camera.on('failure',function(){if(camera===startedCamera)fail('Camera stopped');});
        camera.start().catch(function(){if(camera===startedCamera)fail('Camera unavailable');});
    }
    child.stdout.on('data',function(data){
        if(closed)return;
        buffer+=decoder.write(data);var end;
        while((end=buffer.indexOf('\n'))!==-1){
            var line=buffer.slice(0,end);buffer=buffer.slice(end+1);
            if(line.length>1024*1024){fail('Video response too large');return;}
            try{
                var message=JSON.parse(line);
                if(['ready','signal','state','frame','error','control','groupHttp'].indexOf(message.event)<0)throw Error('Invalid media event');
                if(message.event==='ready'&&setup.video!==false)startCamera();
                if(message.event==='state'&&message.state==='ended')stopCamera();
                receive(message);
            }catch(_){fail('Invalid video response');return;}
        }
        if(buffer.length>1024*1024)fail('Video response too large');
    });
    child.stderr.on('data',function(){});
    child.stdin.on('error',function(){});
    child.on('error',function(){fail('Could not start video');});
    child.on('close',function(){clearTimeout(killTimer);if(!closed){closed=true;stopCamera();receive({event:'error',message:'Video process disconnected'});}});
    send(setup);
    return {send:send,close:close,setCamera:function(enabled){if(!enabled)stopCamera();send({command:'camera',enabled:enabled});if(enabled)startCamera();},hangup:function(){stopCamera();send({command:'hangup'});}};
}
module.exports={available:available,start:start,draw:draw};
