// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
// Native BEam view, using the stock action buttons and labels from the TeleJibo design.
var path = require('path');
var messages = {
    checking: ['Checking compatibility…', 'One moment'],
    missing: ['Development build', 'Native Signal component is missing'],
    failed: ['Could not start Signal', 'Try again after updating SignalJibo'],
    passed: ['Native check passed', 'Tap below to check the Signal connection'],
    connecting: ['Connecting to Signal…', 'One moment'],
    connected: ['Signal connection passed', 'Phone linking and messaging are in development'],
    networkFailed: ['Could not reach Signal', 'Check Jibo’s internet connection and try again']
};

module.exports = function createScreen(jibo, BeSkill, check) {
    return class SignalJiboScreen extends BeSkill {
        constructor() {
            super(...arguments);
            this.view = null;
            this.cancel = null;
            this.generation = 0;
            this.state = 'checking';
            this.diagnostic = '';
        }
        active() {
            var views = jibo.face.views;
            return this.view && views.currentView === this.view && !this.view.inputLocked;
        }
        config(views) {
            var self = this;
            function label(id, text, y, size, color) {
                return {type: 'Label', id: id, text: text, position: {x: 640, y: y},
                    targetAnchor: {x: 0.5, y: 0.5}, bounds: {width: 1090, height: size * 1.6},
                    style: {fontFamily: 'Proxima Nova Soft', fontSize: size, fill: color, align: 'center'}};
            }
            function button(id, icon, x, colors, action) {
                return {type: 'ActionButton', id: id, iconSrc: icon === 'retry' ? path.join(__dirname, '..', 'resources', 'icons', 'retry.png') : 'core://resources/actionIcons/' + icon + '.png',
                    colors: colors, position: {x: x, y: 428}, transform: {scaleX: 0.55, scaleY: 0.55},
                    action: {type: views.ActionData.CALLBACK, data: {callback: function () { if (self.active()) action(); }}}};
            }
            return {viewConfig: {type: 'View', id: 'signaljibo', category: 'gui', ignoreSwipeDown: true, transitionStageOnly: true},
                componentConfigs: [label('title', 'SignalJibo', 82, 64, '#FFFFFF'),
                    label('status', messages.checking[0], 280, 54, '#FFFFFF'),
                    label('detail', messages.checking[1], 350, 36, '#BBC6CA'),
                    button('retry', 'retry', 405, [0x25F2FB, 0x107799], function () { self.runCheck(['passed', 'connected', 'networkFailed'].indexOf(self.state) >= 0 ? 'network' : 'native'); }),
                    button('back', 'back', 730, [0x58586D, 0x282735], function () { self.exit({noElementsOfSurprise: true}); }),
                    {type: 'Label', id: 'retryText', text: 'Try again', position: {x: 477, y: 610}, targetAnchor: {x: 0.5, y: 0.5}, bounds: {width: 320, height: 55}, style: {fontFamily: 'Proxima Nova Light', fontSize: 38, fill: '#FFFFFF', align: 'center'}},
                    {type: 'Label', id: 'backText', text: 'Back', position: {x: 802, y: 610}, targetAnchor: {x: 0.5, y: 0.5}, bounds: {width: 255, height: 55}, style: {fontFamily: 'Proxima Nova Light', fontSize: 38, fill: '#FFFFFF', align: 'center'}}]};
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
        render() {
            if (!this.view || this.view.state === 'destroyed') return;
            var copy = messages[this.state];
            this.view.getComponentById('status').text = copy[0];
            this.view.getComponentById('detail').text = (this.state === 'failed' || this.state === 'networkFailed') && this.diagnostic ? this.diagnostic : copy[1];
            var checking = this.state === 'checking' || this.state === 'connecting';
            this.view.getComponentById('retryText').text = this.state === 'passed' ? 'Check connection' : 'Try again';
            ['retry', 'retryText'].forEach(function (id) {
                var component = this.view.getComponentById(id);
                if (component.display) component.display.visible = !checking;
            }, this);
        }
        runCheck(mode) {
            mode = mode || 'native';
            var self = this, generation = ++this.generation;
            if (this.cancel) this.cancel();
            this.state = mode === 'network' ? 'connecting' : 'checking';
            this.render();
            this.cancel = check(mode, function (result, diagnostic) {
                if (self.generation !== generation || !self.view) return;
                self.diagnostic = diagnostic || '';
                self.state = Object.prototype.hasOwnProperty.call(messages, result) ? result : 'failed';
                self.render();
            });
        }
        close(done) {
            done = done || function () {};
            ++this.generation;
            if (this.cancel) this.cancel();
            this.cancel = null;
            if (!this.view) { done(); return; }
            var views = jibo.face.views, self = this;
            if (views.currentView !== this.view) { this.view = null; done(); return; }
            views.changeView({remove: true, leaveEmpty: views.viewStackLength === 1, transitionClose: views.TRANSITION.OUT},
                function () { self.view = null; done(); }, done);
        }
        destroy(done) { this.close(err => super.destroy(baseErr => done(err || baseErr))); }
    };
};
