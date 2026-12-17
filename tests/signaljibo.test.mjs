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
    const checks = [];
    class BeSkill { exit() {} destroy(done) {done();} }
    const Skill = createScreen({face: {views}}, BeSkill, (mode, done) => {
        const check = {mode, done, cancelled: false}; checks.push(check);
        return () => {check.cancelled = true;};
    });
    return {skill: new Skill(), checks};
}

test('native status never claims messaging is available', () => {
    const {skill, checks} = setup();
    skill.open();
    assert.equal(skill.view.getComponentById('retry').display.visible, false);
    checks[0].done('passed');
    assert.equal(skill.view.getComponentById('status').text, 'Native check passed');
    assert.match(skill.view.getComponentById('detail').text, /check the Signal connection/);
    skill.runCheck('network');
    assert.equal(checks[1].mode, 'network');
    assert.equal(skill.state, 'connecting');
    checks[1].done('connected');
    assert.match(skill.view.getComponentById('detail').text, /in development/);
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
