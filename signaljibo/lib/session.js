// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var fs = require('fs');
var path = require('path');
var launchChat = require('./chat');
var KEY = '__signaljiboSession';
var TEST_KEY = '__signaljiboBackgroundTest';

function create(root, launch) {
    var listeners = [], child = null, connection = null, history = null, call = null, background = false;
    var generation = 0, retryAt = 0, signals = [];
    function emit(value) {
        if (value.event === 'connected' || value.event === 'closed') connection = value;
        if (value.event === 'history') history = value;
        if(value.event==='signaling'){
            if(value.kind==='offer')signals=[value];
            else if(signals.length&&signals[0].id===value.id&&signals[0].peer===value.peer&&signals.length<128)signals.push(value);
        }
        if (value.event === 'call') {
            if (value.state === 'ringing') call = value;
            else if (call && call.id === value.id && call.peer === value.peer) {call=null;signals=[];}
        }
        if(value.event==='attachment'&&!listeners.length){try{require('./attachments').open(value.file);}catch(_){}return;}
        listeners.slice().forEach(function (listener) { listener(value); });
    }
    function ensure() {
        if (child || Date.now()<retryAt) return;
        var current = ++generation;
        var ended = false;
        var started = launch(root, false, function (value) {
            if (current !== generation) return;
            if (value.event === 'closed') { ended=true; child = null; call = null; signals=[]; retryAt=Date.now()+15000; }
            emit(value);
        });
        if(!ended)child=started;
    }
    function stop() {
        ++generation;
        if (child) child.close();
        child = null; connection = null; history = null; call = null; signals=[]; retryAt=0;
    }
    return {
        hasAccount: function () {
            var directory = process.env.SIGNALJIBO_DATA_DIR || '/opt/jibo/Knowledge/signaljibo/account';
            try { return fs.statSync(path.join(directory, 'linked-account.json')).isFile(); }
            catch (_) { return false; }
        },
        setBackground: function (enabled) {
            background = enabled;
            if (!background && !listeners.length) stop();
        },
        ensure: ensure,
        stop: stop,
        incoming: function () {
            if (call && Date.now() >= call.expires) {call=null;signals=[];}
            return call;
        },
        attach: function (listener) {
            listeners.push(listener);
            if (connection) listener(connection);
            if (history) listener(history);
            if(this.incoming()){signals.forEach(listener);listener(call);}
            ensure();
            var closed = false;
            return {
                send: function (peer, body) { if (child) child.send(peer, body); },
                createGroup:function(title){if(child)child.createGroup(title);},
                manageGroup:function(peer,action,value){if(child)child.manageGroup(peer,action,value);},
                conversation:function(peer,action){if(child)child.conversation(peer,action);},
                typing:function(peer,started){if(child)child.typing(peer,started);},
                messageAction:function(value){if(child)child.messageAction(value);},
                markRead:function(peer){if(child)child.markRead(peer);},
                syncContacts:function(){if(child)child.syncContacts();},
                sendAttachment:function(peer,type,file,duration){if(child)child.sendAttachment(peer,type,file,duration);else require('./attachments').discard(file);},
                openAttachment:function(peer,time,index){if(child)child.openAttachment(peer,time,index);},
                mediaSetup:function(peer){if(child)child.mediaSetup(peer);},
                groupHttp:function(value){if(child)child.groupHttp(value);},
                signal:function(value){if(child)child.signal(value);},
                resolve: function (username) { if (child) child.resolve(username); },
                call: function (id, peer, action) { if (child) child.call(id, peer, action); },
                close: function () {
                    if (closed) return;
                    closed = true;
                    listeners = listeners.filter(function (entry) { return entry !== listener; });
                    if (!background && !listeners.length) stop();
                }
            };
        }
    };
}

function get(root) {
    if (!global[KEY]) global[KEY] = create(root, launchChat);
    return global[KEY];
}
function test(root) {
    if (global[TEST_KEY]) return global[TEST_KEY];
    var session = create(root, function (appRoot, _, event) { return launchChat(appRoot, true, event); });
    var active = false, timer = null, expiry = null, controller = null;
    function stop() {
        active = false; clearTimeout(timer); clearTimeout(expiry);
        timer = null; expiry = null;
        session.setBackground(false);
        if (controller) controller.close();
        controller = null;
    }
    var value = {
        incoming: function () { return active ? session.incoming() : null; },
        attach: function (event) { return session.attach(event); },
        schedule: function () {
            if (active) return;
            active = true; session.setBackground(true);
            controller = session.attach(function (event) {
                if (event.event === 'connected' && timer === null) {
                    timer = setTimeout(function () { if (active && controller) controller.call('','','test'); }, 5000);
                } else if (event.event === 'call' && event.state !== 'ringing') stop();
                else if (event.event === 'closed') stop();
            });
            expiry = setTimeout(stop, 75000);
        },
        stop: stop
    };
    global[TEST_KEY] = value;
    return value;
}
module.exports = {
    get: get, create: create, test: test,
    discard: function () {
        if (global[KEY]) global[KEY].stop();
        if (global[TEST_KEY]) global[TEST_KEY].stop();
        delete global[KEY]; delete global[TEST_KEY];
    }
};
