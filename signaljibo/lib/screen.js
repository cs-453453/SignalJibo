// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
// Native face design follows TeleJibo: large type, stock gradient action buttons,
// clear setup steps, a QR plate and the usual swipe-down escape.
var path = require('path');
var qrFactory = require('../vendor/qrcode');
var chatView = require('./chat-view');
var messageView = require('./message-view');
var forwardView = require('./forward-view');
var conversationView = require('./conversation-view');
var groupView = require('./group-view');
var CallTone = require('./call-tone');
var attachments = require('./attachments');
var player = require('./video-player');
var voiceNotes = require('./voice-notes');
var messages = {
    checking: ['Checking compatibility…', 'One moment'],
    missing: ['Development build', 'Native Signal component is missing'],
    failed: ['Could not start Signal', 'Try again after updating SignalJibo'],
    passed: ['Native check passed', 'Check Signal or link your phone'],
    connecting: ['Connecting to Signal…', 'One moment'],
    connected: ['Signal connection passed', 'Ready to link your phone'],
    networkFailed: ['Could not reach Signal', 'Check Jibo’s internet connection and try again'],
    linkNotice: ['Link your phone', 'Development preview: your phone will approve linking'],
    linkWaiting: ['Opening Signal…', 'Getting a fresh linking code'],
    registering: ['Linking your phone…', 'Please wait while Signal registers Jibo'],
    linked: ['Phone linked', 'Open messages to connect to Signal'],
    pending: ['Link needs review', 'Check Linked Devices on your phone'],
    linkFailed: ['Could not link Signal', 'Please try again']
};
var QR_STATES = ['qr', 'linkWaiting'];
var ATTACHMENT_COMPONENTS=['attachmentTitle','attachmentHint','attachmentSend','attachmentSendText','attachmentBack','attachmentBackText','attachmentNext','attachmentNextText','attachmentStop','attachmentStopText'];
var MEDIA_COMPONENTS=['videoStatus','videoPeer','videoHangup','videoHangupText','videoMute','videoMuteText','videoCamera','videoCameraText'];
var CALL_COMPONENTS = ['callTitle','callPeer','callHint','callAccept','callAcceptText','callDecline','callDeclineText'];
function ownIcon(name) { return path.join(__dirname, '..', 'resources', 'icons', name + '.png'); }

module.exports = function createScreen(jibo, BeSkill, check, account, chat, backgroundTest, media) {
    return class SignalJiboScreen extends BeSkill {
        constructor() {
            super(...arguments);
            this.view = null;
            this.cancel = null;
            this.generation = 0;
            this.state = 'checking';
            this.diagnostic = '';
            this.qr = null;
            this.qrSprite = null;
            this.qrTexture = null;
            this.history = []; this.contacts={};this.groups={}; this.blocked=[];this.pinned=[];this.archived=[];this.archiveMode=false; this.peer = null; this.contactPage = 0; this.searchQuery=''; this.typingEnabled=false;this.typingPeers={};this.typingTimer=null;this.outgoingTyping=null;this.typingIdle=null;this.messagePage=0; this.messageTarget=null;this.detailPage=0;this.confirmDelete=false; this.chatNotice = ''; this.chatSession = null; this.draft = ''; this.demo = false; this.upper = false; this.canTestBackground=!!backgroundTest;
            this.incoming = null; this.callTimer = null;
            this.mediaAvailable=!!(media&&media.available());this.mediaSession=null;this.mediaReady=false;this.pendingSignals=[];this.mediaPending=null;this.mediaStatus='';this.mediaVideo=true;this.mediaConnected=false;this.micEnabled=true;this.cameraEnabled=true;this.ownPeer=null;this.videoCanvas=null;this.videoTexture=null;this.videoSprite=null;
            this.canRecordVideo=attachments.supportedVideo();this.canRecordVoice=voiceNotes.available();this.recordingVoice=false;this.attachmentJob=null;this.attachmentPreview=null;this.attachmentUrl=null;this.attachmentSprite=null;this.attachmentTexture=null;this.attachmentElement=null;this.attachmentTimer=null;this.attachmentItem=null;this.attachmentIndex=0;this.attachmentFullscreen=false;
            this.ringTone = new CallTone(jibo,{warn:function(){}},{src:'jibo-anim-db-animations://audio/device/ds_double_pulse_01.m4a',volume:0.7});
        }
        active() {
            var views = jibo.face.views;
            return this.view && views.currentView === this.view && !this.view.inputLocked;
        }
        config(views) {
            var self = this;
            function label(id, text, x, y, size, width, color) {
                return {type: 'Label', id: id, text: text, position: {x: x, y: y},
                    targetAnchor: {x: 0.5, y: 0.5}, bounds: {width: width, height: size * 1.6},
                    style: {fontFamily: 'Proxima Nova Soft', fontSize: size, fill: color, align: 'center'}};
            }
            function button(id, icon, x, y, colors, action) {
                return {type: 'ActionButton', id: id, iconSrc: icon,
                    colors: colors, position: {x: x, y: y}, transform: {scaleX: 0.55, scaleY: 0.55},
                    action: {type: views.ActionData.CALLBACK, data: {callback: function () { if (self.active()) action(); }}}};
            }
            var accent = [0x25F2FB, 0x107799], neutral = [0x58586D, 0x282735];
            var back = 'core://resources/actionIcons/back.png';
            var config = {viewConfig: {type: 'View', id: 'signaljibo', category: 'gui', ignoreSwipeDown: true, transitionStageOnly: true},
                componentConfigs: [label('title', 'SignalJibo', 640, 82, 64, 1090, '#FFFFFF'),
                    label('status', messages.checking[0], 640, 280, 54, 1090, '#FFFFFF'),
                    label('detail', messages.checking[1], 640, 350, 36, 1090, '#BBC6CA'),
                    button('retry', ownIcon('retry'), 225, 428, accent, function () { self.primaryAction(); }),
                    label('retryText', 'Try again', 297, 610, 36, 330, '#FFFFFF'),
                    button('link', ownIcon('link'), 568, 428, accent, function () { self.state = 'linkNotice'; self.render(); }),
                    label('linkText', 'Link phone', 640, 610, 36, 330, '#FFFFFF'),
                    button('back', back, 910, 428, neutral, function () { self.back(); }),
                    label('backText', 'Back', 982, 610, 36, 255, '#FFFFFF'),
                    label('qrTitle', 'Link Signal', 390, 110, 64, 640, '#FFFFFF'),
                    label('qrStep1', '1. Open Signal on your phone', 390, 222, 40, 680, '#FFFFFF'),
                    label('qrStep2', '2. Settings → Linked Devices', 390, 290, 40, 680, '#FFFFFF'),
                    label('qrStep3', '3. Tap + and scan the code', 390, 358, 40, 680, '#FFFFFF'),
                    label('qrHint', 'Waiting for scan…', 390, 430, 34, 630, '#BBC6CA'),
                    button('qrCancel', back, 313, 492, neutral, function () { self.back(); }),
                    label('qrCancelText', 'Cancel', 386, 662, 34, 255, '#FFFFFF'),
                    {type:'Button',id:'testChat',assets:[],position:{x:915,y:35},hitArea:{x:0,y:0,width:320,height:95},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())self.startChat(true);}}}},
                    label('testChatLabel','Test chat',1065,85,32,300,'#25F2FB'),
                    label('callTitle','Incoming video call',640,110,64,1100,'#FFFFFF'),
                    label('callPeer',' ',640,242,44,1100,'#25F2FB'),
                    label('callHint','Tap a button to respond',640,350,36,1100,'#BBC6CA'),
                    button('callAccept', 'core://resources/actionIcons/ok.png', 332, 435, [0x23BD78,0x126C49], function () { self.respondCall('accept'); }),
                    label('callAcceptText','Answer',404,615,36,280,'#FFFFFF'),
                    button('callDecline', 'core://resources/actionIcons/cancel.png', 800, 435, [0xF2474B,0xA3202E], function () { self.respondCall('decline'); }),
                    label('callDeclineText','Decline',872,615,36,280,'#FFFFFF'),
                    label('videoStatus','Connecting…',640,70,46,1000,'#FFFFFF'),
                    label('videoPeer',' ',640,120,30,1000,'#BBC6CA'),
                    button('videoHangup','core://resources/actionIcons/cancel.png',1070,500,[0xF2474B,0xA3202E],function(){self.hangupVideo();}),
                    label('videoHangupText','Hang up',1142,678,32,260,'#FFFFFF'),
                    {type:'Button',id:'videoMute',assets:[],position:{x:30,y:500},hitArea:{x:0,y:0,width:225,height:85},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())self.toggleMic();}}}},
                    label('videoMuteText','Mute mic',142,542,32,225,'#25F2FB'),
                    {type:'Button',id:'videoCamera',assets:[],position:{x:30,y:600},hitArea:{x:0,y:0,width:225,height:85},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())self.toggleCamera();}}}},
                    label('videoCameraText','Camera off',142,642,32,225,'#25F2FB'),
                    label('attachmentTitle','Attachment',640,48,44,1000,'#FFFFFF'),
                    label('attachmentHint',' ',640,105,30,1000,'#BBC6CA'),
                    button('attachmentSend','core://resources/actionIcons/ok.png',1030,400,[0x23BD78,0x126C49],function(){self.sendAttachment();}),
                    label('attachmentSendText','Send',1102,595,36,220,'#FFFFFF'),
                    button('attachmentBack',back,90,400,neutral,function(){self.cancelAttachment();}),
                    label('attachmentBackText','Back',162,595,36,220,'#FFFFFF'),
                    label('attachmentNextText','Next attachment',640,680,32,400,'#25F2FB'),
                    label('attachmentStopText','Stop recording',640,555,44,500,'#FFFFFF'),
                    {type:'Button',id:'attachmentStop',assets:[],position:{x:390,y:500},hitArea:{x:0,y:0,width:500,height:110},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())self.stopVoiceNote();}}}},
                    {type:'Button',id:'attachmentNext',assets:[],position:{x:440,y:625},hitArea:{x:0,y:0,width:400,height:90},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())self.nextAttachment();}}}}]};
            config.componentConfigs=config.componentConfigs.concat(chatView.components(views,self,label,button,ownIcon),messageView.components(views,self,label),forwardView.components(views,self,label),conversationView.components(views,self,label),player.components(views,self,label));
            return config;
        }
        open() {
            if (this.view) return;
            var views = jibo.face.views, self = this;
            this.view = views.createView('View', this.config(views));
            this.view.viewStateStacked = true;
            this.view.addAction(views.ActionData.CALLBACK, {callback: function () { if(self.state==='video')self.hangupVideo();else self.exit({noElementsOfSurprise: true}); }}, true, false, views.GESTURE.SWIPE_DOWN);
            views.changeView({addView: this.view, transitionOpen: views.TRANSITION.IN, transitionClose: views.TRANSITION.OUT},
                function () { self.runCheck(); }, function () { self.exit({noElementsOfSurprise: true}); });
        }
        show(id, visible) {
            var component = this.view.getComponentById(id);
            if (component && component.display) component.display.visible = visible;
        }
        render() {
            if (!this.view || this.view.state === 'destroyed') return;
            var isQr = QR_STATES.indexOf(this.state) >= 0;
            var self = this;
            var isChat=this.state==='chat'||this.state==='keyboard';
            if(this.state!=='chat')chatView.clear(this);
            var isCall=this.state==='ringing';
            var isMedia=this.state==='video';
            var isAttachment=this.state==='attachment';
            var isMessage=this.state==='message',isForward=this.state==='forward',isConversation=this.state==='conversation'||this.state==='groupMember',isGroup=this.state==='group';
            conversationView.names.forEach(function(id){self.show(id,isConversation);});
            forwardView.names.forEach(function(id){self.show(id,isForward||isGroup);});
            messageView.names.forEach(function(id){self.show(id,isMessage);});
            ATTACHMENT_COMPONENTS.forEach(function(id){self.show(id,isAttachment);});
            var isPlayer=isAttachment&&this.attachmentPreview&&/^(video|audio)\//.test(this.attachmentPreview.type)&&this.attachmentElement;
            player.names.forEach(function(id){self.show(id,!!isPlayer);});
            MEDIA_COMPONENTS.forEach(function(id){self.show(id,isMedia);});
            if(!isMedia)self.clearVideo();
            CALL_COMPONENTS.forEach(function(id){self.show(id,isCall);});
            chatView.names.forEach(function(id){self.show(id,self.state==='chat');});
            chatView.keys.forEach(function(id){self.show(id,self.state==='keyboard');});
            if(isChat||isCall||isMedia||isAttachment||isMessage||isForward||isConversation||isGroup){
                ['title','status','detail','back','backText','retry','retryText','link','linkText','testChat','testChatLabel','qrTitle','qrStep1','qrStep2','qrStep3','qrHint','qrCancel','qrCancelText'].forEach(function(id){self.show(id,false);});
                self.clearQr();
                if(isGroup){groupView.render(self);}
                else if(isConversation){conversationView.render(self);}
                else if(isForward){forwardView.render(self);}
                else if(isMessage){messageView.render(self);}
                else if(isAttachment){
                    this.view.getComponentById('attachmentTitle').text=this.recordingVoice||this.attachmentPreview&&this.attachmentPreview.type.indexOf('audio/')===0?'Voice message':this.attachmentPreview?'Attachment preview':'Attachment';
                    self.show('attachmentStop',this.recordingVoice);self.show('attachmentStopText',this.recordingVoice);
                    this.view.getComponentById('attachmentHint').text=this.attachmentStatus||' ';
                    self.show('attachmentSend',!!(this.attachmentPreview&&!this.attachmentItem));self.show('attachmentSendText',!!(this.attachmentPreview&&!this.attachmentItem));
                    var next=!!(this.attachmentItem&&this.attachmentItem.attachments&&this.attachmentItem.attachments.length>1);self.show('attachmentNext',next);self.show('attachmentNextText',next);
                    if(isPlayer){
                        ['attachmentBack','attachmentBackText','attachmentSend','attachmentSendText','attachmentNext','attachmentNextText'].forEach(function(id){self.show(id,false);});
                        self.show('attachmentTitle',!this.attachmentFullscreen);self.show('attachmentHint',!this.attachmentFullscreen||!!this.attachmentStatus);
                        player.render(this);
                    }
                }else if(isCall){
                    this.view.getComponentById('callTitle').text = this.demo ? 'Test incoming call' : (this.incoming.group?'Incoming group call':this.incoming.video?'Incoming video call':'Incoming audio call');
                    this.view.getComponentById('callPeer').text = this.demo ? 'Test contact' : String(this.contacts[this.incoming.peer]||this.incoming.peer).slice(0,36);
                    this.view.getComponentById('callHint').text = this.demo ? 'Synthetic call • tap to respond' : this.mediaAvailable ? 'Tap a button to respond' : 'Video engine is still in development';
                    self.show('callAccept',this.demo||(this.mediaAvailable&&this.pendingSignals.length>0));self.show('callAcceptText',this.demo||(this.mediaAvailable&&this.pendingSignals.length>0));
                }else if(isMedia){
                    this.view.getComponentById('videoStatus').text=this.mediaStatus||'Connecting…';
                    this.view.getComponentById('videoPeer').text=String(this.contacts[this.peer]||this.peer||'').slice(0,36);
                    self.show('videoMute',this.mediaConnected);self.show('videoMuteText',this.mediaConnected);
                    self.show('videoCamera',this.mediaConnected&&this.mediaVideo);self.show('videoCameraText',this.mediaConnected&&this.mediaVideo);
                    this.view.getComponentById('videoMuteText').text=this.micEnabled?'Mute mic':'Unmute mic';
                    this.view.getComponentById('videoCameraText').text=this.cameraEnabled?'Camera off':'Camera on';
                }else chatView.render(self);
                return;
            }
            ['testChat','testChatLabel'].forEach(function(id){self.show(id,!!chat && !isQr && ['passed','connected','networkFailed'].indexOf(self.state)>=0);});
            ['title', 'status', 'detail', 'back', 'backText'].forEach(function (id) { self.show(id, !isQr); });
            ['qrTitle', 'qrStep1', 'qrStep2', 'qrStep3', 'qrHint', 'qrCancel', 'qrCancelText'].forEach(function (id) { self.show(id, isQr); });
            if (isQr) {
                this.show('retry', false); this.show('retryText', false); this.show('link', false); this.show('linkText', false);
                this.view.getComponentById('qrHint').text = this.qr ? 'Waiting for scan…' : 'Getting a fresh code…';
                this.drawQr();
                return;
            }
            this.clearQr();
            var copy = messages[this.state] || messages.failed;
            this.view.getComponentById('status').text = copy[0];
            this.view.getComponentById('detail').text = (this.state === 'failed' || this.state === 'networkFailed' || this.state === 'linkFailed') && this.diagnostic ? this.diagnostic : copy[1];
            var busy = ['checking', 'connecting', 'registering'].indexOf(this.state) >= 0;
            var canLink = account && ['passed', 'connected', 'networkFailed'].indexOf(this.state) >= 0;
            var canRetry = !busy && this.state!=='pending' && (this.state!=='linked'||!!chat);
            this.view.getComponentById('retryText').text = this.state === 'linkNotice' ? 'Continue' :
                this.state === 'linked' ? 'Open messages' : this.state === 'passed' ? 'Check connection' : 'Try again';
            ['retry', 'retryText'].forEach(function (id) { self.show(id, canRetry); });
            ['link', 'linkText'].forEach(function (id) { self.show(id, !!canLink); });
        }
        drawQr() {
            if (!this.qr || !this.view.stage || !global.PIXI || typeof document === 'undefined') { this.clearQr(); return; }
            if (this.qrSprite && this.qrSprite.signalUrl === this.qr) return;
            this.clearQr();
            var canvas = document.createElement('canvas'), size = 390;
            canvas.width = size; canvas.height = size;
            var code = qrFactory(0, 'M'); code.addData(this.qr); code.make();
            var ctx = canvas.getContext('2d'), count = code.getModuleCount(), cell = Math.floor(size / (count + 8));
            var start = Math.floor((size - count * cell) / 2);
            ctx.fillStyle = '#FFFFFF'; ctx.fillRect(0, 0, size, size); ctx.fillStyle = '#000000';
            for (var y = 0; y < count; y++) for (var x = 0; x < count; x++) {
                if (code.isDark(y, x)) ctx.fillRect(start + x * cell, start + y * cell, cell, cell);
            }
            this.qrTexture = global.PIXI.Texture.fromCanvas(canvas);
            this.qrSprite = new global.PIXI.Sprite(this.qrTexture);
            this.qrSprite.position.set(790, 150);
            this.qrSprite.signalUrl = this.qr;
            this.view.stage.addChildAt(this.qrSprite, 0);
        }
        clearQr() {
            if (this.qrSprite) {
                if (this.qrSprite.parent) this.qrSprite.parent.removeChild(this.qrSprite);
                this.qrSprite.signalUrl = null;
                this.qrSprite.destroy(); this.qrTexture.destroy(true);
            }
            this.qrSprite = null; this.qrTexture = null;
        }
        cancelCurrent() {
            ++this.generation;
            if (this.cancel) this.cancel();
            this.cancel = null; this.qr = null; this.clearQr();
        }
        primaryAction() {
            if (this.state === 'linked' && chat) { this.startChat(false); return; }
            if (this.state === 'linkNotice' || this.state === 'linkFailed') { this.beginLink(); return; }
            this.runCheck(['passed', 'connected', 'networkFailed'].indexOf(this.state) >= 0 ? 'network' : 'native');
        }
        back() {
            if(this.state==='ringing'||this.state==='video')return;
            if(this.state==='attachment'){this.cancelAttachment();return;}
            if(this.state==='groupMember'){this.groupConfirm=null;this.state='group';this.render();return;}
            if(this.state==='group'){this.state='conversation';this.render();return;}
            if(this.state==='conversation'){this.state='chat';this.render();return;}
            if(this.state==='forward'){this.forwardPeer=null;this.state='message';this.render();return;}
            if(this.state==='message'){if(this.confirmDelete){this.confirmDelete=false;this.render();return;}this.messageTarget=null;this.state='chat';this.render();return;}
            if(this.state==='keyboard'){this.stopTyping();this.state=this.keyboardMode==='reply'||this.keyboardMode==='edit'?'message':'chat';this.render();return;}
            if(this.state==='chat'){this.stopTyping();this.clearTypingPeers();this.cancelCurrent();if(this.chatSession)this.chatSession.close();this.chatSession=null;this.state=this.demo?'passed':'linked';this.render();return;}
            if (QR_STATES.indexOf(this.state) >= 0 || this.state === 'linkNotice' || this.state === 'linkFailed') {
                this.cancelCurrent(); this.state = 'passed'; this.render(); return;
            }
            this.exit({noElementsOfSurprise: true});
        }
        runCheck(mode) {
            mode = mode || 'native';
            this.cancelCurrent();
            var self = this, generation = this.generation;
            this.state = mode === 'network' ? 'connecting' : 'checking';
            this.render();
            this.cancel = check(mode, function (result, diagnostic) {
                if (self.generation !== generation || !self.view) return;
                self.diagnostic = diagnostic || '';
                self.state = Object.prototype.hasOwnProperty.call(messages, result) ? result : 'failed';
                self.render();
                if(mode==='native'&&result==='passed'&&backgroundTest&&backgroundTest.incoming()){self.startChat(true,true);return;}
                if (mode === 'native' && result === 'passed' && account && chat) self.checkLinkedState();
            });
        }
        checkLinkedState() {
            this.cancelCurrent();
            var self = this, generation = this.generation;
            this.cancel = account('state', function (message) {
                if (self.generation !== generation || !self.view) return;
                if (message.event === 'state' && message.state === 'linked') self.startChat(false);
                else if (message.event === 'state' && message.state === 'pending') { self.state='pending'; self.render(); }
            });
        }
        beginLink() {
            if (!account) return;
            this.cancelCurrent();
            var self = this, generation = this.generation;
            this.state = 'linkWaiting'; this.render();
            this.cancel = account('state', function (message) {
                if (self.generation !== generation || !self.view) return;
                if (message.event === 'state') {
                    if (message.state === 'unlinked') { self.startLink(); return; }
                    self.state = message.state; self.render();
                    if(message.state==='linked'&&chat)self.startChat(false);
                } else if (message.event === 'error') {
                    self.state = 'linkFailed'; self.diagnostic = message.message; self.render();
                }
            });
        }
        startLink() {
            this.cancelCurrent();
            var self = this, generation = this.generation;
            this.state = 'linkWaiting'; this.render();
            this.cancel = account('link', function (message) {
                if (self.generation !== generation || !self.view) return;
                if (message.event === 'qr') { self.qr = message.url; self.state = 'qr'; }
                else {
                    self.qr = null;
                    if (message.event === 'waiting') self.state = 'linkWaiting';
                    else if (message.event === 'registering') self.state = 'registering';
                    else if (message.event === 'linked') self.state = 'linked';
                    else if (message.event === 'error') { self.state = 'linkFailed'; self.diagnostic = message.message; }
                }
                self.render();
            });
        }
        startChat(demo, backgroundDemo) {
            if(!chat)return;
            this.stopTyping();this.clearTypingPeers();this.cancelCurrent();if(this.chatSession)this.chatSession.close();
            var self=this,generation=this.generation;
            this.clearIncoming();this.stopMedia();this.pendingSignals=[];this.demo=demo;this.ownPeer=null;this.history=[];this.contacts={};this.groups={};this.blocked=[];this.pinned=[];this.archived=[];this.archiveMode=false;this.peer=null;this.contactPage=0;this.searchQuery='';this.messagePage=0;this.state='chat';this.chatNotice='Connecting…';this.render();
            var receive=function(message){
                if(self.generation!==generation||!self.view)return;
                if(message.event==='connected'){self.chatNotice='';self.ownPeer=message.self||null;}
                else if(message.event==='history'){
                    self.history=Array.isArray(message.messages)?message.messages:[];self.contacts=message.contacts||{};self.groups=message.groups||{};self.blocked=message.blocked||[];self.pinned=message.pinned||[];self.archived=message.archived||[];self.typingEnabled=message.typingEnabled===true;if(!self.typingEnabled){self.stopTyping();self.clearTypingPeers();}if(self.chatNotice==='Sending…'||self.chatNotice==='Sending attachment…')self.chatNotice='';
                    var peers=self.peers();if(!self.peer&&peers.length&&(self.history.length||peers.length===1))self.peer=peers[0];else if(self.peer&&!self.searchQuery&&self.state==='chat'&&((self.archived.indexOf(self.peer)>=0&&!self.archiveMode)||(self.archiveMode&&self.archived.indexOf(self.peer)<0))){self.peer=peers[0]||null;self.messagePage=0;}
                }else if(message.event==='typing'){self.receiveTyping(message);}
                else if(message.event==='contactSync'){self.chatNotice=message.state==='complete'?'Contacts synchronized':'Waiting for contacts from your phone…';}
                else if(message.event==='resolved'){self.peer=message.peer;self.messagePage=0;self.contacts[message.peer]=message.username;self.chatNotice='';}
                else if(message.event==='attachment'){try{var data=attachments.open(message.file);if(self.state==='attachment'&&self.attachmentItem&&message.peer===self.attachmentItem.peer&&message.timestamp===self.attachmentItem.timestamp&&message.index===self.attachmentIndex){self.attachmentPreview={data:data,type:message.type,duration:message.duration};self.attachmentStatus='';self.displayAttachment();}}catch(_){self.attachmentStatus='Could not open attachment';}}
                else if(message.event==='error'){if(self.state==='attachment')self.attachmentStatus=String(message.message||'Attachment failed');self.chatNotice=String(message.message||'Message error').slice(0,84);if(self.state==='video'&&!self.mediaSession)self.endMedia(self.chatNotice);}
                else if(message.event==='closed'){self.chatNotice='Disconnected';self.clearIncoming();if(self.state==='video')self.endMedia('Signal disconnected');else if(self.state==='ringing')self.state='chat';}
                else if(message.event==='signaling'){
                    if(self.mediaSession&&self.mediaReady)self.mediaSession.send(message);
                    else if(message.kind==='offer')self.pendingSignals=[message];
                    else if(self.pendingSignals.length&&self.pendingSignals[0].id===message.id&&self.pendingSignals[0].peer===message.peer&&self.pendingSignals.length<128)self.pendingSignals.push(message);
                }else if(message.event==='mediaSetup'&&self.mediaPending){self.launchMedia(message);}
                else if(message.event==='groupHttp'&&self.mediaSession){self.mediaSession.send(message);self.lastGroupHttpStatus=message.status;self.lastGroupHttpDiagnostic=message.diagnostic||'';if(message.status>=400&&message.status!==404&&!self.mediaConnected){self.mediaStatus='Call service status '+message.status;}}
                else if(message.event==='signalResult'&&self.mediaSession){self.mediaSession.send(message);}
                else if(message.event==='call') {
                    if(message.state==='ringing'){self.stopTyping();if(self.state==='attachment')self.cancelAttachment();self.ring(message);}
                    else if(self.incoming&&self.incoming.id===message.id&&self.incoming.peer===message.peer){
                        self.clearIncoming();self.state='chat';
                        self.chatNotice=message.state==='test-accepted'?'Test call answered • simulated media':'Call ended';
                    }
                }
                self.render();
            };
            this.chatSession=backgroundDemo?backgroundTest.attach(receive):chat(demo,receive);
            this.render();
        }
        captureVoiceNote(){
            if(this.demo||!this.peer||!this.chatSession||!this.canRecordVoice)return;
            this.cancelAttachment(false);this.state='attachment';this.recordingVoice=true;this.attachmentStatus='Recording… Tap Stop when ready';this.render();
            var self=this,job;
            try{job=voiceNotes.capture(jibo);this.attachmentJob=job;}catch(error){this.recordingVoice=false;this.attachmentStatus=String(error.message);this.render();return;}
            job.promise.then(function(preview){
                if(self.attachmentJob!==job||self.state!=='attachment')return;
                self.attachmentJob=null;self.recordingVoice=false;self.attachmentPreview=preview;self.attachmentStatus='Listen, then tap Send';self.displayAttachment();self.render();
            }).catch(function(error){if(self.attachmentJob===job){self.attachmentJob=null;self.recordingVoice=false;self.attachmentStatus=String(error.message||'Recording failed');self.render();}});
        }
        stopVoiceNote(){if(this.recordingVoice&&this.attachmentJob){this.recordingVoice=false;this.attachmentStatus='Preparing voice message…';this.attachmentJob.stop();this.render();}}
        captureAttachment(video){
            if(this.demo||!this.peer||!this.chatSession)return;
            this.cancelAttachment(false);this.state='attachment';
            this.attachmentStatus=video?'Recording a 5-second clip…':'Taking photo…';this.render();
            var self=this,job;
            try{job=video?attachments.captureVideo(jibo):attachments.capturePhoto(jibo);this.attachmentJob=job;}
            catch(error){this.attachmentStatus=String(error.message);this.render();return;}
            job.promise.then(function(preview){
                if(self.attachmentJob!==job||self.state!=='attachment')return;
                self.attachmentJob=null;self.attachmentPreview=preview;self.attachmentStatus='Tap Send to share';self.displayAttachment();self.render();
            }).catch(function(error){
                if(self.attachmentJob===job){self.attachmentJob=null;self.attachmentStatus=String(error.message||'Camera unavailable');self.render();}
            });
        }
        selectedMessage(){
            var target=this.messageTarget;
            if(!target)return null;
            return this.history.filter(function(item){return item.peer===target.peer&&item.timestamp===target.timestamp&&item.outgoing===target.outgoing;})[0]||null;
        }
        openMessage(index){
            var item=chatView.items(this)[index];
            if(!item)return;
            if(item.attachments&&item.attachments.length){this.openAttachment(index);return;}
            this.messageTarget={peer:item.peer,timestamp:item.timestamp,outgoing:item.outgoing};
            this.detailPage=0;this.confirmDelete=false;this.state='message';
            if(!this.demo&&!item.outgoing&&this.chatSession&&this.chatSession.markRead)this.chatSession.markRead(item.peer);
            this.render();
        }
        pageDetail(direction){this.detailPage=Math.max(0,this.detailPage+direction);this.render();}
        beginMessageAction(action){
            var item=this.selectedMessage();
            if(!item||item.deleted||this.demo)return;
            this.beginKeyboard(action);
            if(action==='edit'){this.draft=item.body;this.render();}
        }
        messageAction(action,extra){
            if(this.demo||!this.messageTarget||!this.chatSession||!this.chatSession.messageAction)return;
            this.chatSession.messageAction(Object.assign({},this.messageTarget,{action:action},extra||{}));
            this.messageTarget=null;this.confirmDelete=false;this.state='chat';this.chatNotice='Sending…';this.render();
        }
        beginForward(){
            var item=this.selectedMessage();if(!item||item.deleted||this.demo||!this.chatSession||(item.attachments&&item.attachments.length))return;
            this.forwardPeer=null;this.forwardPage=0;this.state='forward';this.render();
        }
        chooseForwardPeer(index){if(this.state==='forward'){this.forwardPeer=forwardView.peers(this)[this.forwardPage*4+index]||null;this.render();}}
        pageForward(direction){this.forwardPage=Math.max(0,Math.min(Math.ceil(forwardView.peers(this).length/4)-1,this.forwardPage+direction));this.render();}
        sendForward(){
            var item=this.selectedMessage(),peer=this.forwardPeer;
            if(this.state!=='forward'||!item||item.deleted||!peer||!this.chatSession||forwardView.peers(this).indexOf(peer)<0)return;
            this.chatSession.send(peer,item.body);this.peer=peer;this.messageTarget=null;this.forwardPeer=null;this.messagePage=0;this.state='chat';this.chatNotice='Sending…';this.render();
        }
        reactToMessage(emoji){this.messageAction('reaction',{emoji:emoji});}
        deleteMessage(){
            if(!this.selectedMessage())return;
            if(!this.confirmDelete){this.confirmDelete=true;this.render();return;}
            this.messageAction('delete');
        }
        openAttachment(index){
            var item=chatView.items(this)[index];
            if(!item||!item.attachments||!item.attachments.length||!this.chatSession)return;
            this.cancelAttachment(false);this.attachmentItem=item;this.attachmentIndex=0;this.state='attachment';this.requestAttachment();
        }
        requestAttachment(){
            this.clearAttachmentDisplay();this.attachmentPreview=null;this.attachmentStatus='Downloading attachment…';this.render();
            this.chatSession.openAttachment(this.attachmentItem.peer,this.attachmentItem.timestamp,this.attachmentIndex);
        }
        nextAttachment(){
            if(this.attachmentItem){this.attachmentIndex=(this.attachmentIndex+1)%this.attachmentItem.attachments.length;this.requestAttachment();}
        }
        sendAttachment(){
            if(!this.attachmentPreview||this.attachmentItem||!this.chatSession)return;
            try{
                var preview=this.attachmentPreview,name=attachments.stage(preview.data);
                this.chatSession.sendAttachment(this.peer,preview.type,name,preview.duration);this.chatNotice='Sending attachment…';this.cancelAttachment();
            }catch(error){this.attachmentStatus=String(error.message||'Attachment failed');this.render();}
        }
        displayAttachment(){
            this.clearAttachmentDisplay();
            if(!this.attachmentPreview||!this.view||!this.view.stage||!global.PIXI||typeof document==='undefined')return;
            var self=this,preview=this.attachmentPreview,canvas=document.createElement('canvas');canvas.width=640;canvas.height=360;
            var video=preview.type.indexOf('video/')===0,audio=preview.type.indexOf('audio/')===0,element=document.createElement(video?'video':audio?'audio':'img');
            this.attachmentElement=element;
            this.attachmentUrl=URL.createObjectURL(new Blob([new Uint8Array(preview.data)],{type:preview.type}));
            if(!audio){this.attachmentTexture=global.PIXI.Texture.fromCanvas(canvas);
            this.attachmentSprite=new global.PIXI.Sprite(this.attachmentTexture);this.attachmentSprite.position.set(320,155);
            this.attachmentFullscreen=false;
            this.view.stage.addChildAt(this.attachmentSprite,0);}
            function draw(){
                if(self.attachmentElement!==element||audio)return;
                var width=video?element.videoWidth:element.naturalWidth,height=video?element.videoHeight:element.naturalHeight;
                if(!width||!height)return;
                var scale=Math.min(canvas.width/width,canvas.height/height),ctx=canvas.getContext('2d');ctx.fillStyle='#000';ctx.fillRect(0,0,canvas.width,canvas.height);
                ctx.drawImage(element,(canvas.width-width*scale)/2,(canvas.height-height*scale)/2,width*scale,height*scale);
                self.attachmentTexture.baseTexture.update();
            }
            element.onerror=function(){if(self.attachmentElement===element){self.attachmentStatus='This media format cannot be displayed';self.render();}};
            if(video||audio){
                element.loop=false;element.preload='auto';element.signalJiboDuration=preview.duration;element.autoplay=!audio||!!this.attachmentItem;element.muted=video&&!this.attachmentItem;
                function update(){if(self.attachmentElement===element){draw();player.render(self);}}
                var probing=false;
                function finishProbe(){
                    if(!probing||self.attachmentElement!==element)return;
                    probing=false;clearTimeout(self.attachmentProbeTimer);self.attachmentProbeTimer=null;
                    try{element.currentTime=0;}catch(_){}
                    self.playAttachment(element);update();
                }
                element.onloadedmetadata=function(){
                    if(element.duration!==Infinity||player.duration(element))return;
                    // A complete WebM recording can omit its duration in the header.
                    // Seeking to the local blob's end lets Chromium discover it.
                    probing=true;element.pause();
                    try{element.currentTime=1e10;}catch(_){finishProbe();return;}
                    self.attachmentProbeTimer=setTimeout(finishProbe,1500);
                };
                element.onloadeddata=update;element.ontimeupdate=update;element.onplay=update;element.onpause=update;element.onended=update;element.onseeked=function(){if(probing)finishProbe();else update();};element.ondurationchange=update;
                this.attachmentTimer=setInterval(update,100);element.src=this.attachmentUrl;if(element.autoplay)this.playAttachment(element);
            }
            else {element.onload=draw;element.src=this.attachmentUrl;}
        }
        playAttachment(element){
            var self=this,playing=element.play();
            if(playing&&playing.catch)playing.catch(function(){if(self.attachmentElement===element){self.attachmentStatus='Media playback unavailable';self.render();}});
        }
        toggleAttachmentPlayback(){
            var element=this.attachmentElement;if(!element||!this.attachmentPreview||!/^(video|audio)\//.test(this.attachmentPreview.type))return;
            if(element.paused||element.ended){if(element.ended)player.seek(element,0);this.playAttachment(element);}else element.pause();
            this.render();
        }
        seekAttachment(ratio){if(this.attachmentElement&&this.attachmentPreview&&/^(video|audio)\//.test(this.attachmentPreview.type)){player.seek(this.attachmentElement,ratio);this.render();}}
        toggleAttachmentFullscreen(){
            if(!this.attachmentSprite||!this.attachmentElement||!this.attachmentPreview||this.attachmentPreview.type.indexOf('video/')!==0)return;
            this.attachmentFullscreen=!this.attachmentFullscreen;
            this.attachmentSprite.position.set(this.attachmentFullscreen?0:320,this.attachmentFullscreen?0:155);
            this.attachmentSprite.width=this.attachmentFullscreen?1280:640;this.attachmentSprite.height=this.attachmentFullscreen?720:360;
            this.render();
        }
        clearAttachmentDisplay(){
            player.clear(this);this.attachmentFullscreen=false;clearTimeout(this.attachmentProbeTimer);this.attachmentProbeTimer=null;
            clearInterval(this.attachmentTimer);this.attachmentTimer=null;
            if(this.attachmentElement){var element=this.attachmentElement;this.attachmentElement=null;element.onloadedmetadata=element.onloadeddata=element.ontimeupdate=element.onplay=element.onpause=element.onended=element.onseeked=element.ondurationchange=element.onerror=element.onload=null;if(element.pause)element.pause();element.src='';}
            if(this.attachmentUrl){URL.revokeObjectURL(this.attachmentUrl);this.attachmentUrl=null;}
            if(this.attachmentSprite){if(this.attachmentSprite.parent)this.attachmentSprite.parent.removeChild(this.attachmentSprite);this.attachmentSprite.destroy();this.attachmentTexture.destroy(true);}
            this.attachmentSprite=null;this.attachmentTexture=null;
        }
        cancelAttachment(render){
            if(this.attachmentJob){var job=this.attachmentJob;this.attachmentJob=null;job.cancel();}
            this.recordingVoice=false;this.clearAttachmentDisplay();this.attachmentPreview=null;this.attachmentItem=null;this.attachmentIndex=0;
            if(render!==false){this.state='chat';this.render();}
        }
        clearIncoming(){
            clearTimeout(this.callTimer);this.callTimer=null;this.incoming=null;this.ringTone.stop();
        }
        ring(message){
            if(!message.id||!message.peer||message.expires<=Date.now())return;
            this.clearIncoming();this.incoming=message;if(message.group&&message.signal)this.pendingSignals=[message.signal];this.state='ringing';this.ringTone.start();
            var self=this;
            this.callTimer=setTimeout(function(){
                self.clearIncoming();if(self.state==='ringing'){self.state='chat';self.chatNotice='Missed call';self.render();}
            },Math.min(60000,message.expires-Date.now()));
        }
        respondCall(action){
            if(this.state!=='ringing'||!this.incoming||!this.chatSession)return;
            if(action==='accept'&&!this.demo){
                if(this.mediaAvailable)this.beginMedia(true);
                return;
            }
            this.ringTone.stop();
            this.chatSession.call(this.incoming.id,this.incoming.peer,action);
        }
        beginMedia(incoming,video){
            if(!this.mediaAvailable||!this.chatSession||this.demo||(!incoming&&(!this.peer||this.peer===this.ownPeer)))return;
            if(jibo.privacyController&&jibo.privacyController.enabled){this.chatNotice='Turn off privacy mode to make a call';this.state='chat';this.clearIncoming();this.render();return;}
            if(incoming&&(!this.incoming||!this.pendingSignals.length))return;
            if(incoming){this.peer=this.incoming.peer;video=!!this.incoming.video;}
            this.mediaVideo=video!==false;this.mediaConnected=false;this.micEnabled=true;this.cameraEnabled=this.mediaVideo;
            this.mediaPending={incoming:incoming,peer:this.peer,video:this.mediaVideo};
            this.clearIncoming();this.mediaReady=false;this.mediaStatus='Connecting…';this.state='video';
            this.chatSession.mediaSetup(this.peer);this.render();
        }
        launchMedia(setup){
            var self=this,pending=this.mediaPending;
            if(!pending)return;
            if(setup.group){this.mediaStatus='Joining group…';this.lastGroupHttpStatus=null;this.lastGroupHttpDiagnostic='';}
            try{
                this.mediaSession=media.start(Object.assign({},setup,{video:pending.video}),function(event){
                    if(event.event==='groupHttp'){if(self.chatSession&&self.chatSession.groupHttp)self.chatSession.groupHttp(event);if(!self.mediaConnected){self.mediaStatus='Contacting call server…';self.render();}return;}
                    if(event.event==='signal'){if(self.chatSession)self.chatSession.signal(event.kind==='groupOpaque'?Object.assign({},event,{peer:pending.peer}):event);return;}
                    if(self.state!=='video')return;
                    if(event.event==='ready'){
                        self.mediaReady=true;
                        if(pending.incoming){
                            self.pendingSignals.forEach(function(signal){self.mediaSession.send(signal);});
                            self.pendingSignals=[];
                        }
                        if(setup.group)self.mediaSession.send({command:'groupStart',peer:pending.peer,video:pending.video,ring:!pending.incoming});else if(!pending.incoming)self.mediaSession.send({command:'start',peer:pending.peer,video:pending.video});
                    }else if(event.event==='state'){
                        if(event.state==='ended'){var reason=event.reason;if(setup.group&&reason!=='DeviceExplicitlyDisconnected'){self.endMedia('Group call: '+(self.lastGroupHttpStatus?'HTTP '+self.lastGroupHttpStatus+' ': '')+(self.lastGroupHttpDiagnostic||reason||'ended'));return;}self.endMedia(reason==='ConnectionFailure'?'Could not connect the call':reason==='Timeout'?'Call timed out':reason==='SignalingFailure'?'Call signaling failed':reason==='InternalFailure'?'Call media failed':'Call ended');return;}
                        self.mediaConnected=event.state==='connected';
                        self.mediaStatus=event.state==='connected'?(pending.video?'Video call':'Voice call'):event.state==='ringing'?'Ringing…':'Connecting…';
                    }else if(event.event==='frame'&&pending.video){self.drawVideo(event);}
                    else if(event.event==='error'){self.endMedia(event.message||'Call failed');return;}
                    self.render();
                });
                this.mediaPending=null;
            }catch(error){this.endMedia(String(error.message||'Video unavailable'));}
        }
        drawVideo(frame){
            if(!this.view||!this.view.stage||!global.PIXI||typeof document==='undefined')return;
            if(!this.videoCanvas){
                this.videoCanvas=document.createElement('canvas');this.videoCanvas.width=320;this.videoCanvas.height=240;
                this.videoTexture=global.PIXI.Texture.fromCanvas(this.videoCanvas);
                this.videoSprite=new global.PIXI.Sprite(this.videoTexture);
                this.videoSprite.position.set(280,150);this.videoSprite.width=720;this.videoSprite.height=540;
                this.view.stage.addChildAt(this.videoSprite,0);
            }
            if(media.draw(this.videoCanvas,frame))this.videoTexture.baseTexture.update();
        }
        clearVideo(){
            if(this.videoSprite){if(this.videoSprite.parent)this.videoSprite.parent.removeChild(this.videoSprite);this.videoSprite.destroy();this.videoTexture.destroy(true);}
            this.videoCanvas=null;this.videoTexture=null;this.videoSprite=null;
        }
        stopMedia(){
            if(this.mediaSession)this.mediaSession.close();
            this.mediaSession=null;this.mediaReady=false;this.mediaPending=null;this.clearVideo();
        }
        endMedia(message){
            var session=this.mediaSession;
            this.mediaSession=null;this.mediaReady=false;this.mediaPending=null;
            if(session)setTimeout(function(){session.close();},300);
            this.clearVideo();this.chatNotice=message;this.state='chat';this.render();
        }
        toggleMic(){
            if(!this.mediaConnected||!this.mediaSession)return;
            this.micEnabled=!this.micEnabled;this.mediaSession.send({command:'microphone',enabled:this.micEnabled});this.render();
        }
        toggleCamera(){
            if(!this.mediaConnected||!this.mediaVideo||!this.mediaSession||!this.mediaSession.setCamera)return;
            if(!this.cameraEnabled&&jibo.privacyController&&jibo.privacyController.enabled)return;
            this.cameraEnabled=!this.cameraEnabled;this.mediaSession.setCamera(this.cameraEnabled);this.render();
        }
        hangupVideo(){
            if(this.mediaSession){this.mediaSession.hangup();this.mediaStatus='Hanging up…';this.render();}
            else this.endMedia('Call canceled');
        }
        testCall(){
            if(this.demo&&this.chatSession)this.chatSession.call('','','test');
        }
        testBackgroundCall(){
            if(this.demo&&backgroundTest){backgroundTest.schedule();this.exit({noElementsOfSurprise:true});}
        }
        peers(){
            var seen=Object.create(null),peers=[],self=this;
            this.history.slice().reverse().forEach(function(item){if(!seen[item.peer]){seen[item.peer]=true;peers.push(item.peer);}});
            Object.keys(this.contacts).forEach(function(peer){if(!seen[peer])peers.push(peer);});
            var query=(this.searchQuery||'').toLowerCase();
            peers=peers.filter(function(peer){
                if(query)return String(self.contacts[peer]||peer).toLowerCase().indexOf(query)!==-1||self.history.some(function(item){return item.peer===peer&&String(item.body||'').toLowerCase().indexOf(query)!==-1;});
                return (self.archived.indexOf(peer)>=0)===self.archiveMode;
            });
            return peers.filter(function(peer){return self.pinned.indexOf(peer)>=0;}).concat(peers.filter(function(peer){return self.pinned.indexOf(peer)<0;}));
        }
        toggleArchive(){this.archiveMode=!this.archiveMode;this.searchQuery='';this.contactPage=0;this.messagePage=0;this.peer=this.peers()[0]||null;this.render();}
        manageConversation(){if(this.peer&&!this.demo&&this.chatSession&&this.chatSession.conversation){this.groupConfirm=null;this.state='conversation';this.render();}}
        isGroupInvited(){var group=this.groups[this.peer];return !!(group&&group.pending.indexOf(this.ownPeer)>=0&&group.members.indexOf(this.ownPeer)<0);}
        respondGroupInvite(accept){if(!this.isGroupInvited()||!this.chatSession||!this.chatSession.manageGroup)return;if(!accept&&this.groupConfirm!=='decline'){this.groupConfirm='decline';this.render();return;}this.chatSession.manageGroup(this.peer,accept?'accept':'decline','');if(!accept)this.peer=null;this.groupConfirm=null;this.state='chat';this.render();}
        openGroupMembers(){this.groupPage=0;this.groupSelected=null;this.groupConfirm=null;this.groupInviting=false;this.state='group';this.render();}
        selectGroupMember(i){this.groupSelected=groupView.rows(this)[this.groupPage*4+i]||null;this.groupConfirm=null;this.render();}
        pageGroup(direction){this.groupPage=Math.max(0,Math.min(Math.ceil(groupView.rows(this).length/4)-1,this.groupPage+direction));this.groupSelected=null;this.groupConfirm=null;this.render();}
        groupListAction(){if(!this.groupInviting&&this.groupSelected&&this.groupSelected!==this.ownPeer){this.state='groupMember';this.render();return;}this.toggleGroupInviting();}
        toggleGroupInviting(){if(this.groupInviting&&this.groupSelected){this.groupAction('invite','invite',this.groupSelected);return;}this.groupInviting=!this.groupInviting;this.groupPage=0;this.groupSelected=null;this.groupConfirm=null;this.render();}
        confirmGroupRole(){var group=this.groups[this.peer];if(group&&this.groupSelected)this.groupAction('role',group.admins.indexOf(this.groupSelected)>=0?'member':'admin',this.groupSelected);}
        confirmGroupRemove(){if(this.groupSelected)this.groupAction('remove','remove',this.groupSelected);}
        groupAction(confirm,action,value){if(!this.chatSession||!this.chatSession.manageGroup)return;if(this.groupConfirm!==confirm){this.groupConfirm=confirm;this.render();return;}this.chatSession.manageGroup(this.peer,action,value);this.groupInviting=false;this.groupSelected=null;this.groupConfirm=null;this.groupPage=0;this.state='chat';this.render();}
        setConversation(action){
            if(this.state!=='conversation'||!this.peer||!this.chatSession||!this.chatSession.conversation)return;
            this.chatSession.conversation(this.peer,action);this.state='chat';this.contactPage=0;
            if(action==='archive'||action==='unarchive'){this.peer=null;this.messagePage=0;}
            this.render();
        }
        selectPeer(i){var peer=this.peers()[this.contactPage*4+i];if(peer){this.peer=peer;this.messagePage=0;var query=(this.searchQuery||'').toLowerCase();if(query){var messages=chatView.messages(this);for(var index=messages.length-1;index>=0;index--){if(String(messages[index].body||'').toLowerCase().indexOf(query)!==-1){this.messagePage=Math.floor((messages.length-1-index)/5);break;}}}if(!this.demo&&this.chatSession&&this.chatSession.markRead)this.chatSession.markRead(peer);this.render();}}
        pageMessages(direction){this.messagePage=Math.max(0,Math.min(Math.ceil(chatView.messages(this).length/5)-1,this.messagePage+direction));this.render();}
        pageContacts(direction){this.contactPage=Math.max(0,Math.min(Math.ceil(this.peers().length/4)-1,this.contactPage+direction));this.render();}
        receiveTyping(message){
            if(!this.typingEnabled||this.blocked.indexOf(message.peer)>=0)return;
            if(message.started&&message.expires>Date.now())this.typingPeers[message.peer]=message.expires;else delete this.typingPeers[message.peer];
            this.scheduleTypingExpiry();
        }
        scheduleTypingExpiry(){
            clearTimeout(this.typingTimer);this.typingTimer=null;var self=this,now=Date.now();
            Object.keys(this.typingPeers).forEach(function(peer){if(self.typingPeers[peer]<=now)delete self.typingPeers[peer];});
            var deadlines=Object.keys(this.typingPeers).map(function(peer){return self.typingPeers[peer];});
            if(deadlines.length)this.typingTimer=setTimeout(function(){self.scheduleTypingExpiry();self.render();},Math.max(1,Math.min.apply(null,deadlines)-now));
        }
        clearTypingPeers(){clearTimeout(this.typingTimer);this.typingTimer=null;this.typingPeers={};}
        noteTyping(){
            if(!this.typingEnabled||this.demo||this.keyboardMode!=='body'||!this.peer||this.peer===this.ownPeer||this.peer.indexOf('group:')===0||this.blocked.indexOf(this.peer)>=0||!this.chatSession||!this.chatSession.typing)return;
            var now=Date.now();if(!this.outgoingTyping||now-this.outgoingTyping.sent>=10000){this.chatSession.typing(this.peer,true);this.outgoingTyping={peer:this.peer,sent:now};}
            clearTimeout(this.typingIdle);var self=this;this.typingIdle=setTimeout(function(){self.stopTyping();},3000);
        }
        stopTyping(){
            clearTimeout(this.typingIdle);this.typingIdle=null;
            if(this.outgoingTyping&&this.chatSession&&this.chatSession.typing)this.chatSession.typing(this.outgoingTyping.peer,false);
            this.outgoingTyping=null;
        }
        clearSearch(){this.searchQuery='';this.contactPage=0;var peers=this.peers();if(this.peer&&peers.indexOf(this.peer)<0){this.peer=peers[0]||null;this.messagePage=0;}this.render();}
        beginKeyboard(mode){if(mode==='body'&&!this.peer)return;this.keyboardMode=mode;this.draft='';this.upper=false;this.state='keyboard';this.render();}
        typeKey(key){if(this.draft.length<(this.keyboardMode==='peer'?80:2048)){this.draft+=this.upper?(key==='-'?'_':key.toUpperCase()):key;this.noteTyping();this.render();}}
        eraseKey(){this.draft=this.draft.slice(0,-1);if(this.draft)this.noteTyping();else this.stopTyping();this.render();}
        finishKeyboard(){
            var value=this.draft.trim();if(!value)return;this.stopTyping();
            if(this.keyboardMode==='groupCreate'||this.keyboardMode==='groupRename'){if(this.chatSession){if(this.keyboardMode==='groupCreate'&&this.chatSession.createGroup)this.chatSession.createGroup(value);else if(this.chatSession.manageGroup)this.chatSession.manageGroup(this.peer,'rename',value);}this.draft='';this.chatNotice='Updating group…';this.state='chat';this.render();return;}
            if(this.keyboardMode==='search'){this.searchQuery=value;this.contactPage=0;this.draft='';this.state='chat';this.render();return;}
            if(this.keyboardMode==='reply'||this.keyboardMode==='edit'){this.messageAction(this.keyboardMode,{body:value});this.draft='';return;}
            if(this.keyboardMode==='peer'){
                if(/^(?:PNI:)?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value)){
                    this.peer=value.toLowerCase().replace(/^pni:/,'PNI:');this.chatNotice='';
                }else if(/^[a-zA-Z_][a-zA-Z_0-9]*\.[0-9]{2,}$/.test(value)&&this.chatSession){
                    this.chatNotice='Finding username…';this.chatSession.resolve(value);
                }else{
                    this.chatNotice='Enter a Signal username such as alex.01';
                }
            }else if(this.chatSession){this.chatSession.send(this.peer,value);this.messagePage=0;this.chatNotice='Sending…';}
            this.draft='';this.state='chat';this.render();
        }
        close(done) {
            done = done || function () {};
            this.stopTyping();this.clearTypingPeers();this.cancelCurrent();
            this.cancelAttachment(false);
            chatView.clear(this);
            this.clearIncoming();
            if(this.mediaSession)this.mediaSession.hangup();
            this.stopMedia();
            if(this.chatSession)this.chatSession.close();this.chatSession=null;
            if (!this.view) { done(); return; }
            var views = jibo.face.views, self = this;
            if (views.currentView !== this.view) { this.view = null; done(); return; }
            views.changeView({remove: true, leaveEmpty: views.viewStackLength === 1, transitionClose: views.TRANSITION.OUT},
                function () { self.view = null; done(); }, done);
        }
        destroy(done) { this.close(err => super.destroy(baseErr => done(err || baseErr))); }
    };
};
