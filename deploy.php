<?php

namespace Deployer;

require 'recipe/common.php';

set('application', 'monkey-ferrous-scribe');
set('keep_releases', 3);

set('repository', 'git@github.com:fafabedo/monkey-rust-ferrous-scribe.git');

set('shared_files', ['.env']);
set('shared_dirs', []);
set('writable_dirs', []);

// ─── Hosts ───────────────────────────────────────────────────────────────────

host('34.224.173.177')
    ->stage('prod')
    ->user('webdeploy')
    ->identityFile('~/.ssh/id_rsa')
    ->forwardAgent(true)
    ->set('deploy_path', '/var/www/services/scribe.monkeylibrary.app');

// host('lightsail-server-01.monkeylibrary.app')
//     ->stage('prod')
//     ->user('webdeploy')
//     ->identityFile('~/.ssh/id_rsa')
//     ->forwardAgent(true)
//     ->set('deploy_path', '/var/www/scribe.monkeylibrary.app');

host('athens-temporary.venux-channel.com')
  ->stage('staging')
  ->user('fabricio')
  ->identityFile('~/.ssh/id_rsa')
  ->forwardAgent(FALSE)
  ->set('deploy_path', '/home/fabricio/Apps/monkey-ferrous-scribe');

// ─── Tasks ───────────────────────────────────────────────────────────────────

task('app:build', function () {
  cd('{{release_path}}');
  run('bash install.sh', ['timeout' => null]);
});

task('app:restart', function () {
  run('sudo -n systemctl restart monkey-ferrous-scribe');
});

task('deploy', [
  'deploy:info',
  'deploy:prepare',
  'deploy:lock',
  'deploy:release',
  'deploy:update_code',
  'deploy:shared',
  'deploy:writable',
  'app:build',
  'deploy:clear_paths',
  'deploy:symlink',
  'app:restart',
  'deploy:unlock',
  'cleanup',
]);

after('deploy:failed', 'deploy:unlock');
