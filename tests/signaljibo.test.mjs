import test from 'node:test';
import assert from 'node:assert/strict';
import createScreen from '../signaljibo/lib/screen.js';

function setup() {
    const views = {
        ActionData: {CALLBACK: 'callback'}, GESTURE: {SWIPE_DOWN: 'down'}, TRANSITION: {IN: 'in', OUT: 'out'},
        createView(type, config) {
            const components = Object.fromEntries(config.componentConfigs.map(item => [item.id, {...item, display: {visible: true}}]));
            return {addAction() {}, getComponentById(id) {return components[id];}};
        },
        changeView(options, done) { this.currentView = options.addView || null; done(); }
    };
    const checks = [], accountEvents = [];
    class BeSkill { exit() {} destroy(done) {done();} }
    const Skill = createScreen({face: {views}}, BeSkill, (mode, done) => {
        const check = {mode, done, cancelled: false}; checks.push(check);
        return () => {check.cancelled = true;};
    }, (mode, event) => {
        const operation = {mode, event, cancelled: false}; accountEvents.push(operation);
        return () => {operation.cancelled = true;};
    });
    return {skill: new Skill(), checks, accountEvents};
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
    assert.match(skill.view.getComponentById('detail').text, /in development/);
    assert.equal(accountEvents.length, 0);
    skill.primaryAction(); assert.equal(accountEvents[0].mode, 'state');
    accountEvents[0].event({event:'state',state:'unlinked'});
    assert.equal(accountEvents[1].mode,'link');
    accountEvents[1].event({event:'qr',url:'sgnl://linkdevice?fixture'});
    assert.equal(skill.state, 'qr'); assert.equal(skill.qr, 'sgnl://linkdevice?fixture');
    skill.back(); assert.equal(skill.state, 'passed'); assert.equal(skill.qr, null);
    assert.equal(accountEvents[1].cancelled, true);
    accountEvents[1].event({event:'linked'}); assert.equal(skill.state, 'passed');
});

test('an existing pending account prevents another QR session', () => {
    const {skill, checks, accountEvents} = setup(); skill.open(); checks[0].done('passed');
    skill.beginLink(); accountEvents[0].event({event:'state',state:'pending'});
    assert.equal(skill.state,'pending'); assert.equal(accountEvents.length,1);
});
