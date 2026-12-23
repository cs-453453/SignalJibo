// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var spawn = require('child_process').spawn;
var path = require('path');
var StringDecoder = require('string_decoder').StringDecoder;
var launch = require('./native-check').launch;

module.exports = function (root, demo, receive) {
    var directory = process.env.SIGNALJIBO_DATA_DIR || '/opt/jibo/Knowledge/signaljibo/account';
    var child, closed = false, buffer = '', decoder = new StringDecoder('utf8');
    function stop() { if (!closed) { closed = true; buffer = ''; if (child) child.kill(); } }
    function fail(message){receive({event:'error',message:message});stop();receive({event:'closed'});}
    try {
        var spec = launch(root, demo ? 'chatDemo' : 'chat', path.resolve(directory));
        child = spawn(spec.command, spec.args, {env: {PATH: '/usr/bin:/bin', LANG:'C'}, stdio: ['pipe', 'pipe', 'pipe']});
    } catch (_) { fail('Could not start messages'); return {close:stop,send:function(){},call:function(){},resolve:function(){},mediaSetup:function(){},signal:function(){}}; }
    child.stdout.on('data', function (data) {
        if (closed) return;
        buffer += decoder.write(data);
        var end;
        while ((end=buffer.indexOf('\n')) !== -1) {
            var line=buffer.slice(0,end); buffer=buffer.slice(end+1);
            if (line.length>1024*1024) {fail('Message data too large');return;}
            try {
                var value=JSON.parse(line);
                if (!value || ['connected','history','error','closed','call','resolved','signaling','mediaSetup','signalResult','attachment','contactSync','typing','groupHttp'].indexOf(value.event)<0) throw Error('invalid response');
                receive(value);
            } catch (_) { fail('Invalid message response');return; }
        }
        if (buffer.length>1024*1024) {fail('Message data too large');}
    });
    child.stderr.on('data',function () {}); // Never write private message data to the robot log.
    child.on('error',function () { if(!closed){fail('Signal process failed');} });
    child.on('close',function () { if(!closed){closed=true;receive({event:'closed'});} });
    child.stdin.on('error',function () {});
    return {close:stop,send:function (peer,body) {
        if (closed || !child.stdin.writable) {receive({event:'error',message:'Messages disconnected'});return;}
        child.stdin.write(JSON.stringify({command:'send',peer:peer,body:body})+'\n');
    }, createGroup:function(title){if(!closed)child.stdin.write(JSON.stringify({command:"createGroup",title:title})+"\n");}, manageGroup:function(peer,action,value){if(!closed)child.stdin.write(JSON.stringify({command:"manageGroup",peer:peer,action:action,value:value})+"\n");}, conversation:function(peer,action){if(!closed)child.stdin.write(JSON.stringify({command:"conversation",peer:peer,action:action})+"\n");}, typing:function(peer,started){if(!closed)child.stdin.write(JSON.stringify({command:"typing",peer:peer,started:started})+"\n");}, messageAction:function(value){if(!closed)child.stdin.write(JSON.stringify(Object.assign({},value,{command:"messageAction"}))+"\n");}, markRead:function(peer){if(!closed)child.stdin.write(JSON.stringify({command:"markRead",peer:peer})+"\n");}, syncContacts:function(){if(!closed)child.stdin.write('{"command":"syncContacts"}\n');}, sendAttachment:function(peer,type,file,duration){if(!closed&&child.stdin.writable)child.stdin.write(JSON.stringify({command:'sendAttachment',peer:peer,type:type,file:file,duration:duration})+'\n');else{require('./attachments').discard(file);receive({event:'error',message:'Messages disconnected'});}},
    openAttachment:function(peer,timestamp,index){if(!closed)child.stdin.write(JSON.stringify({command:'openAttachment',peer:peer,timestamp:timestamp,index:index})+'\n');}, mediaSetup:function(peer){if(!closed)child.stdin.write(JSON.stringify({command:'mediaSetup',peer:peer})+'\n');}, groupHttp:function(value){if(!closed)child.stdin.write(JSON.stringify(Object.assign({},value,{command:'groupHttp'}))+'\n');},
    signal:function(value){if(!closed)child.stdin.write(JSON.stringify(Object.assign({},value,{command:'signal'}))+'\n');},
    resolve:function (username) {
        if (!closed && child.stdin.writable) child.stdin.write(JSON.stringify({command:'resolve',username:username})+'\n');
    }, call:function (id,peer,action) {
        if (!closed && child.stdin.writable) child.stdin.write(JSON.stringify({command:'call',id:id,peer:peer,action:action})+'\n');
    }};
};
