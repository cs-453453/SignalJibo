// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var spawn = require('child_process').spawn;
var path = require('path');
var StringDecoder = require('string_decoder').StringDecoder;
var launch = require('./native-check').launch;

module.exports = function link(root, mode, event) {
    var directory = process.env.SIGNALJIBO_DATA_DIR || '/opt/jibo/Knowledge/signaljibo/account';
    var spec, child, buffer = '', stderr = '', decoder = new StringDecoder('utf8'), closed = false;
    function failure(message) {
        if (closed) return;
        closed = true;
        event({event: 'error', message: message});
        if (child) child.kill();
    }
    try {
        spec = launch(root, mode, path.resolve(directory));
        child = spawn(spec.command, spec.args, {env: {PATH: '/usr/bin:/bin', LANG: 'C'}, stdio: ['ignore', 'pipe', 'pipe']});
    } catch (_) {
        failure('Could not start account linking');
        return function () {};
    }
    var terminal = false;
    child.stdout.on('data', function (data) {
        if (closed) return;
        buffer += decoder.write(data);
        var end;
        while ((end = buffer.indexOf('\n')) >= 0) {
            if (end > 4096) { failure('Native linking response too large'); return; }
            var line = buffer.slice(0, end); buffer = buffer.slice(end + 1);
            try {
                var message = JSON.parse(line);
                if (!message || ['qr', 'waiting', 'registering', 'linked', 'state'].indexOf(message.event) < 0) throw Error('invalid event');
                if (message.event === 'qr' && (typeof message.url !== 'string' || !/^sgnl:\/\/linkdevice\?/.test(message.url) || message.url.length > 2048)) throw Error('invalid code');
                if (message.event === 'state' && ['linked', 'pending', 'unlinked'].indexOf(message.state) < 0) throw Error('invalid account state');
                if (message.event === 'linked' || message.event === 'state') terminal = true;
                event(message);
            } catch (_) { failure('Invalid account-linking response'); return; }
        }
        if (buffer.length > 4096) failure('Native linking response too large');
    });
    // The native helper emits only fixed error messages and does not log QR data.
    child.stderr.on('data', function (data) { stderr = (stderr + data.toString()).slice(-256); });
    child.on('error', function () { failure('Could not start account linking'); });
    child.on('close', function (code) {
        if (closed) return;
        if (code !== 0 || !terminal) failure(stderr.trim().slice(0, 96) || 'Linking connection ended');
        closed = true; buffer = ''; stderr = '';
    });
    return function () { if (!closed) { closed = true; buffer = ''; stderr = ''; child.kill(); } };
};
