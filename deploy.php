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

host('scribe.monkeylibrary.app')
  ->stage('prod')
  ->user('fabricio')
  ->identityFile('~/.ssh/id_ed25519')
  ->forwardAgent(FALSE)
  ->set('deploy_path', '/home/fabricio/Apps/monkey-ferrous-scribe');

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
  run('sudo systemctl restart monkey-ferrous-scribe');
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
