// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
// Native face design follows TeleJibo: large type, stock gradient action buttons,
// clear setup steps, a QR plate and the usual swipe-down escape.
var path = require('path');
var qrFactory = require('../vendor/qrcode');
var messages = {
    checking: ['Checking compatibility…', 'One moment'],
    missing: ['Development build', 'Native Signal component is missing'],
    failed: ['Could not start Signal', 'Try again after updating SignalJibo'],
    passed: ['Native check passed', 'Check Signal or link your phone'],
    connecting: ['Connecting to Signal…', 'One moment'],
    connected: ['Signal connection passed', 'Ready to link your phone'],
    networkFailed: ['Could not reach Signal', 'Check Jibo’s internet connection and try again'],
    linkNotice: ['Link your phone', 'Preview: messaging and calls are in development'],
    linkWaiting: ['Opening Signal…', 'Getting a fresh linking code'],
    registering: ['Linking your phone…', 'Please wait while Signal registers Jibo'],
    linked: ['Phone linked', 'Messaging and calls are in development'],
    pending: ['Link needs review', 'Check Linked Devices on your phone'],
    linkFailed: ['Could not link Signal', 'Please try again']
};
var QR_STATES = ['qr', 'linkWaiting'];
function ownIcon(name) { return path.join(__dirname, '..', 'resources', 'icons', name + '.png'); }

module.exports = function createScreen(jibo, BeSkill, check, account) {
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
            return {viewConfig: {type: 'View', id: 'signaljibo', category: 'gui', ignoreSwipeDown: true, transitionStageOnly: true},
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
                    label('qrCancelText', 'Cancel', 386, 662, 34, 255, '#FFFFFF')]};
        }
        open() {
            if (this.view) return;
            var views = jibo.face.views, self = this;
            this.view = views.createView('View', this.config(views));
            this.view.viewStateStacked = true;
            this.view.addAction(views.ActionData.CALLBACK, {callback: function () { self.exit({noElementsOfSurprise: true}); }}, true, false, views.GESTURE.SWIPE_DOWN);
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
            var canRetry = !busy && ['linked', 'pending'].indexOf(this.state) < 0;
            this.view.getComponentById('retryText').text = this.state === 'linkNotice' ? 'Continue' :
                this.state === 'passed' ? 'Check connection' : 'Try again';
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
            if (this.state === 'linkNotice' || this.state === 'linkFailed') { this.beginLink(); return; }
            this.runCheck(['passed', 'connected', 'networkFailed'].indexOf(this.state) >= 0 ? 'network' : 'native');
        }
        back() {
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
        close(done) {
            done = done || function () {};
            this.cancelCurrent();
            if (!this.view) { done(); return; }
            var views = jibo.face.views, self = this;
            if (views.currentView !== this.view) { this.view = null; done(); return; }
            views.changeView({remove: true, leaveEmpty: views.viewStackLength === 1, transitionClose: views.TRANSITION.OUT},
                function () { self.view = null; done(); }, done);
        }
        destroy(done) { this.close(err => super.destroy(baseErr => done(err || baseErr))); }
    };
};
