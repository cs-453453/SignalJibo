import test from 'node:test';
import assert from 'node:assert/strict';
import sessions from '../signaljibo/lib/session.js';
import background from '../signaljibo/background.js';

test('one linked connection stays active when the screen closes and wakes it for a ring', t => {
    t.mock.timers.enable({apis:['setInterval']});
    let listener, launches=0, closes=0;
    const session = sessions.create('/test', (root,demo,event) => {
        launches++; listener=event;
        return {send(){},call(){},close(){closes++;}};
    });
    session.hasAccount = () => true;
    const opened=[];
    let open=false;
    const stop=background.startWithSession({isOpen:()=>open,open:value=>opened.push(value)},session);
    assert.equal(launches,1);
    const screen=session.attach(()=>{});
    screen.close();
    assert.equal(closes,0);
    listener({event:'call',id:'42',peer:'test',state:'ringing',expires:Date.now()+60000});
    t.mock.timers.tick(2000);
    assert.deepEqual(opened,[{call_id:'42'}]);
    open=true;
    t.mock.timers.tick(2000);
    assert.equal(opened.length,1);
    const seen=[];
    const reopened=session.attach(value=>seen.push(value));
    assert.equal(launches,1);
    assert.equal(seen[0].state,'ringing');
    listener({event:'call',id:'42',peer:'test',state:'ended'});
    open=false;
    t.mock.timers.tick(5000);
    assert.equal(opened.length,1);
    reopened.close();
    stop();
    assert.equal(closes,1);
});

test('synthetic background call can open skill without a real account', t => {
    t.mock.timers.enable({apis:['setInterval']});
    const session={setBackground(){},hasAccount:()=>false,ensure(){throw Error('should not start live account');},stop(){}};
    let incoming=null;
    const opened=[];
    const stop=background.startWithSession({isOpen:()=>false,open:value=>opened.push(value)},session,{incoming:()=>incoming});
    incoming={id:'42'};
    t.mock.timers.tick(2000);
    assert.deepEqual(opened,[{call_id:'42'}]);
    incoming=null;
    t.mock.timers.tick(5000);
    assert.equal(opened.length,1);
    stop();
});
