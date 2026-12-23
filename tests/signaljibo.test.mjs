import test from 'node:test';
import assert from 'node:assert/strict';
import createScreen from '../signaljibo/lib/screen.js';

function setup(media) {
    const views = {
        ActionData: {CALLBACK: 'callback'}, GESTURE: {SWIPE_DOWN: 'down'}, TRANSITION: {IN: 'in', OUT: 'out'},
        createView(type, config) {
            const components = Object.fromEntries(config.componentConfigs.map(item => [item.id, {...item, display: {visible: true}}]));
            return {addAction() {}, getComponentById(id) {return components[id];}};
        },
        changeView(options, done) { this.currentView = options.addView || null; done(); }
    };
    const checks = [], accountEvents = [], chats = [];
    class BeSkill { exit() {} destroy(done) {done();} }
    const Skill = createScreen({face: {views}}, BeSkill, (mode, done) => {
        const check = {mode, done, cancelled: false}; checks.push(check);
        return () => {check.cancelled = true;};
    }, (mode, event) => {
        const operation = {mode, event, cancelled: false}; accountEvents.push(operation);
        return () => {operation.cancelled = true;};
    }, (demo, event) => {
        const session = {demo, event, messages: [], calls: [], resolutions: [], signals: [], actions:[], typing:[], conversations:[], groups:[], groupHttp:[], mediaSetups:0, closed: false}; chats.push(session);
        return {close() {session.closed = true;}, send(peer, body) {session.messages.push({peer, body});}, call(id,peer,action){session.calls.push({id,peer,action});}, resolve(username){session.resolutions.push(username);},messageAction(value){session.actions.push(value);},typing(peer,started){session.typing.push({peer,started});},conversation(peer,action){session.conversations.push({peer,action});},createGroup(title){session.groups.push({title});},manageGroup(peer,action,value){session.groups.push({peer,action,value});},mediaSetup(){session.mediaSetups++;},groupHttp(value){session.groupHttp.push(value);},signal(value){session.signals.push(value);}};
    }, undefined, media);
    return {skill: new Skill(), checks, accountEvents, chats};
}

test('native status never claims messaging is available', () => {
    const {skill, checks} = setup();
    skill.open();
    assert.equal(skill.view.getComponentById('retry').display.visible, false);
    checks[0].done('passed');
    assert.equal(skill.view.getComponentById('status').text, 'Native check passed');
    assert.match(skill.view.getComponentById('detail').text, /Check Signal or link your phone/);
    skill.runCheck('network');
    assert.equal(checks[1].mode, 'network');
    assert.equal(skill.state, 'connecting');
    checks[1].done('connected');
    assert.match(skill.view.getComponentById('detail').text, /Ready to link/);
    assert.equal(skill.view.getComponentById('retry').display.visible, true);
});

test('retry and close invalidate previous results', () => {
    const {skill, checks} = setup(); skill.open();
    checks[0].done('failed'); skill.runCheck();
    assert.equal(checks[0].cancelled, true);
    checks[0].done('passed'); assert.equal(skill.state, 'checking');
    checks[1].done('missing'); assert.equal(skill.state, 'missing');
    skill.close(); assert.equal(skill.view, null); assert.equal(checks[1].cancelled, true);
    checks[1].done('passed'); assert.equal(skill.state, 'missing');
});

 test('linking requires an explicit preview notice and clears QR state on cancel', () => {
    const {skill, checks, accountEvents} = setup(); skill.open(); checks[0].done('passed');
    const link = skill.view.getComponentById('link'); link.action.data.callback();
    assert.equal(skill.state, 'linkNotice');
    assert.match(skill.view.getComponentById('detail').text, /Development preview/);
    assert.equal(accountEvents.length, 1);
    skill.primaryAction(); assert.equal(accountEvents[1].mode, 'state');
    accountEvents[1].event({event:'state',state:'unlinked'});
    assert.equal(accountEvents[2].mode,'link');
    accountEvents[2].event({event:'qr',url:'sgnl://linkdevice?fixture'});
    assert.equal(skill.state, 'qr'); assert.equal(skill.qr, 'sgnl://linkdevice?fixture');
    skill.back(); assert.equal(skill.state, 'passed'); assert.equal(skill.qr, null);
    assert.equal(accountEvents[2].cancelled, true);
    accountEvents[2].event({event:'linked'}); assert.equal(skill.state, 'passed');
});

test('an existing pending account prevents another QR session', () => {
    const {skill, checks, accountEvents} = setup(); skill.open(); checks[0].done('passed');
    skill.beginLink(); accountEvents[1].event({event:'state',state:'pending'});
    assert.equal(skill.state,'pending'); assert.equal(accountEvents.length,2);
});

test('synthetic conversation, touch composition and return to status', () => {
    const {skill, checks, chats} = setup();
    skill.open(); checks[0].done('passed');
    skill.view.getComponentById('testChat').action.data.callback();
    const chat = chats[0];
    assert.equal(chat.demo, true);
    chat.event({event:'connected'});
    chat.event({event:'history',messages:[{peer:'test-peer',body:'Hello',outgoing:false}]});
    assert.equal(skill.peer,'test-peer');
    assert.equal(skill.view.getComponentById('chTitle').text,'Test messages');
    assert.equal(skill.view.getComponentById('chLine0').text,'Them: Hello');
    skill.view.getComponentById('chCompose').action.data.callback();
    skill.typeKey('h'); skill.typeKey('i');
    skill.finishKeyboard();
    assert.deepEqual(chat.messages,[{peer:'test-peer',body:'hi'}]);
    chat.event({event:'history',messages:[{peer:'test-peer',body:'hi',outgoing:true}]});
    assert.equal(skill.view.getComponentById('chLine0').text,'You: hi');
    skill.back();
    assert.equal(chat.closed,true);
    chat.event({event:'closed'});
    assert.equal(skill.state,'passed');
});

test('already linked account opens conversation view after native check', () => {
    const {skill, checks, accountEvents, chats} = setup();
    skill.open(); checks[0].done('passed');
    accountEvents[0].event({event:'state',state:'linked'});
    assert.equal(skill.state,'chat');
    assert.equal(chats[0].demo,false);
});

test('Note to self is selected automatically in a newly linked account', () => {
    const {skill, checks, accountEvents, chats} = setup();
    skill.open(); checks[0].done('passed');
    accountEvents[0].event({event:'state',state:'linked'});
    const chat = chats[0];
    const self = '01010101-0101-0101-0101-010101010101';
    chat.event({event:'history',messages:[],contacts:{[self]:'Note to self'}});
    assert.equal(skill.peer,self);
    assert.equal(skill.view.getComponentById('chPeer').text,'Note to self ›');
    skill.view.getComponentById('chCompose').action.data.callback();
    skill.typeKey('h'); skill.typeKey('i'); skill.finishKeyboard();
    assert.deepEqual(chat.messages,[{peer:self,body:'hi'}]);
    skill.close();
});

test('incoming accept screen responds only to its touch buttons', () => {
    const {skill, checks, chats} = setup();
    skill.open(); checks[0].done('passed'); skill.startChat(true);
    const chat = chats[0];
    chat.event({event:'call',id:'42',peer:'test-peer',state:'ringing',video:true,expires:Date.now()+60000});
    assert.equal(skill.state,'ringing');
    assert.equal(skill.view.getComponentById('callAccept').display.visible,true);
    skill.back();
    assert.deepEqual(chat.calls,[]);
    assert.equal(skill.state,'ringing');
    skill.view.getComponentById('callAccept').action.data.callback();
    assert.deepEqual(chat.calls,[{id:'42',peer:'test-peer',action:'accept'}]);
    chat.event({event:'call',id:'42',peer:'test-peer',state:'test-accepted'});
    assert.equal(skill.state,'chat');
    assert.match(skill.chatNotice,/simulated media/);
    skill.close();
});

test('live incoming preview has a touch decline but no unsupported video answer', () => {
    const {skill, checks, chats} = setup();
    skill.open(); checks[0].done('passed'); skill.startChat(false);
    const chat = chats[0];
    chat.event({event:'call',id:'100',peer:'live-peer',state:'ringing',video:true,expires:Date.now()+60000});
    assert.equal(skill.view.getComponentById('callAccept').display.visible,false);
    skill.view.getComponentById('callDecline').action.data.callback();
    assert.deepEqual(chat.calls,[{id:'100',peer:'live-peer',action:'decline'}]);
    skill.close();
});

test('username lookup displays a friendly contact and selects the resolved recipient', () => {
    const {skill, checks, chats} = setup();
    skill.open(); checks[0].done('passed'); skill.startChat(false);
    const chat=chats[0];
    skill.beginKeyboard('peer');
    for (const key of 'alex.01') skill.typeKey(key);
    skill.finishKeyboard();
    assert.deepEqual(chat.resolutions,['alex.01']);
    const peer='01010101-0101-0101-0101-010101010101';
    chat.event({event:'resolved',peer,username:'alex.01'});
    chat.event({event:'history',messages:[],contacts:{[peer]:'alex.01'}});
    assert.equal(skill.peer,peer);
    assert.equal(skill.view.getComponentById('chPeer').text,'alex.01 ›');
    assert.match(skill.view.getComponentById('chContactLabel0').text,/alex.01/);
    skill.close();
});

test('a packaged media engine starts only when the incoming call is touched', () => {
    let callback, started=0, stopped=0;
    const commands=[];
    const media={available:()=>true,start(setup,event){started++;callback=event;return {send:value=>commands.push(value),hangup(){},close(){stopped++;}};}};
    const {skill, checks, chats}=setup(media);
    skill.open(); checks[0].done('passed'); skill.startChat(false);
    const chat=chats[0];
    chat.event({event:'signaling',command:'receive',kind:'offer',peer:'alice',id:'42',opaque:'fixture'});
    chat.event({event:'call',state:'ringing',peer:'alice',id:'42',video:true,expires:Date.now()+60000});
    assert.equal(skill.state,'ringing');
    assert.equal(started,0);
    assert.equal(chat.mediaSetups,0);
    skill.back();assert.equal(started,0);
    skill.view.getComponentById('callAccept').action.data.callback();
    assert.equal(skill.state,'video');
    assert.equal(chat.mediaSetups,1);
    chat.event({event:'mediaSetup',command:'setup',device:2,relays:[]});
    assert.equal(started,1);
    callback({event:'ready'});
    assert.equal(commands[0].kind,'offer');
    callback({event:'signal',id:'42',peer:'alice',kind:'answer',opaque:'answer'});
    assert.equal(chat.signals[0].kind,'answer');
    chat.event({event:'signalResult',command:'sent',id:'42',ok:true});
    assert.equal(commands[1].command,'sent');
    callback({event:'state',state:'connected'});
    assert.equal(skill.view.getComponentById('videoStatus').text,'Video call');
    skill.close();
    assert.equal(stopped,1);
});

test('voice-only calls never request a video camera and cannot call Note to Self', () => {
    const commands=[];let setupValue,callback;
    const media={available:()=>true,start(setup,event){setupValue=setup;callback=event;return {send:value=>commands.push(value),hangup(){},close(){}};}};
    const {skill,checks,chats}=setup(media);skill.open();checks[0].done('passed');skill.startChat(false);
    const chat=chats[0];chat.event({event:'connected',self:'self'});
    chat.event({event:'history',messages:[],contacts:{self:'Note to self',test:'Test contact'}});
    skill.peer='self';skill.render();
    assert.equal(skill.view.getComponentById('chVoiceCall').display.visible,false);
    skill.beginMedia(false,false);assert.equal(chat.mediaSetups,0);
    skill.peer='test';skill.render();skill.view.getComponentById('chVoiceCall').action.data.callback();
    assert.equal(chat.mediaSetups,1);
    chat.event({event:'mediaSetup',device:2,relays:[]});
    assert.equal(setupValue.video,false);
    callback({event:'ready'});
    assert.deepEqual(commands[0],{command:'start',peer:'test',video:false});
    callback({event:'state',state:'connected'});
    assert.equal(skill.view.getComponentById('videoStatus').text,'Voice call');
    skill.close();
});

test('conversation history pages preserve message order and older attachments', () => {
    const {skill,checks,chats}=setup();skill.open();checks[0].done('passed');skill.startChat(false);
    const chat=chats[0];chat.event({event:'history',contacts:{alex:'Alex'},messages:Array.from({length:7},(_,i)=>({peer:'alex',body:'Message '+i,timestamp:i+1,outgoing:i%2===0}))});
    assert.match(skill.view.getComponentById('chLine0').text,/Message 2/);
    skill.view.getComponentById('chHistoryOlder').action.data.callback();
    assert.match(skill.view.getComponentById('chLine0').text,/Message 0/);
    assert.match(skill.view.getComponentById('chLine1').text,/Message 1/);
    skill.view.getComponentById('chHistoryNewer').action.data.callback();
    assert.match(skill.view.getComponentById('chLine4').text,/Message 6/);
    skill.close();
});

test('message bubbles open details and actions require a deliberate touch', () => {
    const {skill,checks,chats}=setup();skill.open();checks[0].done('passed');skill.startChat(false);
    const chat=chats[0],time=Date.now()-1000;
    chat.event({event:'history',contacts:{alex:'Alex'},messages:[{peer:'alex',body:'Hello there',outgoing:true,timestamp:time}]});
    skill.view.getComponentById('chItem0').action.data.callback();
    assert.equal(skill.state,'message');
    assert.equal(skill.view.getComponentById('msgLine0').text,'Hello there');
    skill.view.getComponentById('msgDelete').action.data.callback();
    assert.equal(skill.view.getComponentById('msgDeleteLabel').text,'Confirm delete');
    assert.equal(chat.actions.length,0);
    skill.back();assert.equal(skill.confirmDelete,false);
    skill.view.getComponentById('msgReact1').action.data.callback();
    assert.deepEqual(chat.actions,[{peer:'alex',timestamp:time,outgoing:true,action:'reaction',emoji:'👍'}]);
    skill.view.getComponentById('chItem0').action.data.callback();
    skill.view.getComponentById('msgReply').action.data.callback();skill.typeKey('h');skill.typeKey('i');skill.finishKeyboard();
    assert.deepEqual(chat.actions[1],{peer:'alex',timestamp:time,outgoing:true,action:'reply',body:'hi'});
    skill.close();
});

test('chat search finds contacts and older message text then opens the matching page', () => {
    const {skill,checks,chats}=setup();skill.open();checks[0].done('passed');skill.startChat(false);
    const chat=chats[0];chat.event({event:'history',contacts:{alex:'Alex',sam:'Sam'},messages:Array.from({length:7},(_,i)=>({peer:'alex',body:i===0?'Earlier appointment':'Message '+i,timestamp:i+1,outgoing:true}))});
    skill.view.getComponentById('chSearch').action.data.callback();
    for(const character of 'appointment')skill.typeKey(character);
    skill.finishKeyboard();assert.deepEqual(skill.peers(),['alex']);
    skill.selectPeer(0);assert.equal(skill.messagePage,1);
    assert.match(skill.view.getComponentById('chLine0').text,/Earlier appointment/);
    skill.view.getComponentById('chSearch').action.data.callback();
    assert.deepEqual(skill.peers(),['alex','sam']);
    skill.beginKeyboard('search');for(const character of 'sam')skill.typeKey(character);
    skill.finishKeyboard();assert.deepEqual(skill.peers(),['sam']);
    skill.close();
});

test('connected call controls toggle the microphone and camera by touch', () => {
    const commands=[], cameras=[];let callback;
    const media={available:()=>true,start(setup,event){callback=event;return {send:value=>commands.push(value),setCamera:value=>cameras.push(value),hangup(){},close(){}};}};
    const {skill,checks,chats}=setup(media);skill.open();checks[0].done('passed');skill.startChat(false);
    const chat=chats[0];chat.event({event:'connected',self:'self'});
    chat.event({event:'history',messages:[],contacts:{alex:'Alex'}});
    skill.beginMedia(false,true);chat.event({event:'mediaSetup',device:2,relays:[]});callback({event:'ready'});
    assert.equal(skill.view.getComponentById('videoMute').display.visible,false);
    callback({event:'state',state:'connected'});
    skill.view.getComponentById('videoMute').action.data.callback();
    assert.equal(skill.view.getComponentById('videoMuteText').text,'Unmute mic');
    assert.deepEqual(commands[1],{command:'microphone',enabled:false});
    skill.view.getComponentById('videoCamera').action.data.callback();
    assert.deepEqual(cameras,[false]);
    skill.view.getComponentById('videoCamera').action.data.callback();
    assert.deepEqual(cameras,[false,true]);
    skill.close();
});

test('video attachment controls pause, resume, seek, and toggle fullscreen safely', () => {
    const {skill,checks}=setup();skill.open();checks[0].done('passed');
    skill.state='attachment';skill.attachmentPreview={type:'video/webm'};
    const element={duration:120,currentTime:10,paused:false,ended:false,pause(){this.paused=true;},play(){this.paused=false;}};
    skill.attachmentElement=element;
    const position=[];skill.attachmentSprite={position:{set(x,y){position.push([x,y]);}},width:640,height:360,destroy(){}};skill.attachmentTexture={destroy(){}};
    skill.render();assert.equal(skill.view.getComponentById('playerPlayLabel').text,'Pause');
    skill.view.getComponentById('playerPlay').action.data.callback();assert.equal(element.paused,true);
    assert.equal(skill.view.getComponentById('playerPlayLabel').text,'Play');
    skill.view.getComponentById('playerSeek10').action.data.callback();assert.equal(element.currentTime,60);
    assert.equal(skill.view.getComponentById('playerTime').text,'1:00 / 2:00');assert.equal(element.paused,true);
    skill.view.getComponentById('playerFullscreen').action.data.callback();assert.equal(skill.attachmentSprite.width,1280);
    assert.deepEqual(position[0],[0,0]);assert.equal(skill.view.getComponentById('attachmentTitle').display.visible,false);
    skill.view.getComponentById('playerFullscreen').action.data.callback();assert.deepEqual(position[1],[320,155]);
    element.ended=true;element.currentTime=120;skill.view.getComponentById('playerPlay').action.data.callback();assert.equal(element.currentTime,0);
    skill.cancelAttachment();assert.equal(skill.attachmentFullscreen,false);assert.equal(skill.attachmentElement,null);
    skill.close();
});


test('typing signals honor the synchronized setting and stop when leaving the keyboard', () => {
    const {skill,checks,chats}=setup();skill.open();checks[0].done('passed');skill.startChat(false);
    const chat=chats[0],history={event:'history',contacts:{alex:'Alex'},messages:[{peer:'alex',body:'Hello',timestamp:1}]};
    chat.event(history);skill.beginKeyboard('body');skill.typeKey('a');assert.deepEqual(chat.typing,[]);skill.back();
    chat.event({...history,typingEnabled:true});skill.beginKeyboard('body');skill.typeKey('a');skill.typeKey('b');
    assert.deepEqual(chat.typing,[{peer:'alex',started:true}]);skill.back();assert.deepEqual(chat.typing[1],{peer:'alex',started:false});
    chat.event({event:'typing',peer:'alex',started:true,expires:Date.now()+15000});assert.equal(skill.view.getComponentById('chDraft').text,'Typing…');
    chat.event({event:'typing',peer:'alex',started:false,expires:Date.now()+15000});assert.notEqual(skill.view.getComponentById('chDraft').text,'Typing…');
    skill.close();
});

test('forwarding requires selecting an unblocked recipient and another send touch', () => {
    const {skill,checks,chats}=setup();skill.open();checks[0].done('passed');skill.startChat(false);
    const chat=chats[0];chat.event({event:'history',contacts:{alex:'Alex',sam:'Sam',blocked:'Blocked'},blocked:['blocked'],messages:[{peer:'alex',body:'Forward this',timestamp:1,outgoing:false}]});
    skill.openMessage(0);skill.view.getComponentById('msgForward').action.data.callback();assert.equal(skill.state,'forward');
    assert.equal(skill.view.getComponentById('forwardSend').display.visible,false);
    skill.view.getComponentById('forwardPeer1').action.data.callback();assert.equal(chat.messages.length,0);
    assert.equal(skill.view.getComponentById('forwardSend').display.visible,true);
    skill.view.getComponentById('forwardSend').action.data.callback();assert.deepEqual(chat.messages,[{peer:'sam',body:'Forward this'}]);
    assert.equal(skill.state,'chat');assert.equal(skill.peer,'sam');skill.close();
});


test('conversation options pin, archive and restore chats without removing their messages', () => {
    const {skill,checks,chats}=setup();skill.open();checks[0].done('passed');skill.startChat(false);
    const chat=chats[0];const history={event:'history',contacts:{alex:'Alex',sam:'Sam'},messages:[{peer:'alex',body:'One',timestamp:1},{peer:'sam',body:'Two',timestamp:2}]};
    chat.event(history);assert.deepEqual(skill.peers(),['sam','alex']);
    skill.selectPeer(1);skill.view.getComponentById('chManage').action.data.callback();assert.equal(skill.state,'conversation');
    skill.view.getComponentById('conversationPin').action.data.callback();assert.deepEqual(chat.conversations[0],{peer:'alex',action:'pin'});
    chat.event({...history,pinned:['alex']});assert.deepEqual(skill.peers(),['alex','sam']);
    skill.manageConversation();skill.view.getComponentById('conversationArchive').action.data.callback();
    assert.deepEqual(chat.conversations[1],{peer:'alex',action:'archive'});
    chat.event({...history,archived:['alex']});assert.deepEqual(skill.peers(),['sam']);
    skill.view.getComponentById('chArchive').action.data.callback();assert.equal(skill.peer,'alex');assert.deepEqual(skill.peers(),['alex']);
    skill.manageConversation();assert.equal(skill.view.getComponentById('conversationArchiveLabel').text,'Unarchive chat');
    skill.view.getComponentById('conversationArchive').action.data.callback();assert.deepEqual(chat.conversations[2],{peer:'alex',action:'unarchive'});
    chat.event(history);assert.deepEqual(skill.peers(),[]);skill.toggleArchive();assert.deepEqual(skill.peers(),['sam','alex']);assert.equal(skill.history.length,2);skill.close();
});

test('voice message preview uses the same seek and play controls without fullscreen', () => {
    const {skill,checks}=setup();skill.open();checks[0].done('passed');
    skill.state='attachment';skill.attachmentPreview={type:'audio/mpeg'};
    const element={duration:10,currentTime:0,paused:true,ended:false,pause(){this.paused=true;},play(){this.paused=false;}};
    skill.attachmentElement=element;skill.render();
    assert.equal(skill.view.getComponentById('attachmentTitle').text,'Voice message');
    assert.equal(skill.view.getComponentById('playerFullscreen').display.visible,false);
    skill.view.getComponentById('playerPlay').action.data.callback();assert.equal(element.paused,false);
    skill.view.getComponentById('playerSeek10').action.data.callback();assert.equal(element.currentTime,5);
    skill.cancelAttachment();assert.equal(element.paused,true);skill.close();
});


test('group creation and member management require explicit touch actions',()=>{
 const {skill,checks,chats}=setup();skill.open();checks[0].done('passed');skill.startChat(false);
 const chat=chats[0];chat.event({event:'connected',self:'own'});
 chat.event({event:'history',contacts:{own:'Me',alex:'Alex',sam:'Sam','group:test':'Group'},groups:{'group:test':{members:['own','alex'],admins:['own'],pending:[]}},messages:[{peer:'group:test',body:'Hello',timestamp:1}]});
 skill.view.getComponentById('chNewGroup').action.data.callback();for(const key of 'Test')skill.typeKey(key);skill.finishKeyboard();assert.deepEqual(chat.groups[0],{title:'Test'});
 skill.peer='group:test';skill.manageConversation();skill.openGroupMembers();skill.selectGroupMember(1);skill.confirmGroupRemove();assert.equal(chat.groups.length,1);skill.confirmGroupRemove();assert.deepEqual(chat.groups[1],{peer:'group:test',action:'remove',value:'alex'});
 skill.openGroupMembers();skill.toggleGroupInviting();skill.selectGroupMember(0);skill.toggleGroupInviting();assert.equal(chat.groups.length,2);skill.toggleGroupInviting();assert.deepEqual(chat.groups[2],{peer:'group:test',action:'invite',value:'sam'});skill.close();
});


test('group call coordinates media start and authenticated HTTP response routing',()=>{
 const commands=[];let callback;const media={available:()=>true,start(setup,event){callback=event;return {send:value=>commands.push(value),hangup(){},close(){}};}};
 const {skill,checks,chats}=setup(media);skill.open();checks[0].done('passed');skill.startChat(false);const chat=chats[0];
 chat.event({event:'connected',self:'own'});chat.event({event:'history',contacts:{'group:test':'Group'},groups:{'group:test':{members:['own'],admins:['own'],pending:[]}},messages:[]});
 skill.beginMedia(false,false);chat.event({event:'mediaSetup',device:2,group:{id:'test'}});callback({event:'ready'});assert.deepEqual(commands[0],{command:'groupStart',peer:'group:test',video:false,ring:true});
 callback({event:'groupHttp',requestId:7,url:'https://sfu.voip.signal.org/' });assert.equal(chat.groupHttp[0].requestId,7);
 chat.event({event:'groupHttp',command:'groupHttpResponse',requestId:7,status:200,body:'e30='});assert.equal(commands[1].requestId,7);
 callback({event:'state',state:'connected'});assert.equal(skill.view.getComponentById('videoStatus').text,'Voice call');callback({event:'groupHttp',requestId:8});assert.equal(skill.view.getComponentById('videoStatus').text,'Voice call');skill.close();
});


test('pending group invitations hide messages and require explicit acceptance',()=>{
 const {skill,checks,chats}=setup();skill.open();checks[0].done('passed');skill.startChat(false);const chat=chats[0];chat.event({event:'connected',self:'own'});
 chat.event({event:'history',contacts:{'group:test':'Invite'},groups:{'group:test':{members:['alex'],admins:['alex'],pending:['own']}},messages:[]});
 assert.equal(skill.view.getComponentById('chCompose').display.visible,false);skill.manageConversation();assert.equal(skill.view.getComponentById('conversationPinLabel').text,'Accept invitation');
 skill.view.getComponentById('conversationArchive').action.data.callback();assert.equal(chat.groups.length,0);skill.view.getComponentById('conversationArchive').action.data.callback();assert.deepEqual(chat.groups[0],{peer:'group:test',action:'decline',value:''});skill.close();
});
