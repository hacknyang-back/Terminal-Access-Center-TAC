# A Linux server inside this Windows, for tests/score: Ubuntu in WSL 1, which shares the network with
# Windows and needs no virtual machine. Only on a machine that GitHub throws away.
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw 'Only on a machine of GitHub Actions.' }
$root = "$env:RUNNER_TEMP\root.tar.gz"
$url = 'https://cdimage.ubuntu.com/ubuntu-base/releases/24.04/release/ubuntu-base-24.04.5-base-amd64.tar.gz'
Invoke-WebRequest $url -OutFile $root
if ((Get-FileHash $root).Hash -ne 'E77B6F10C2590CEF872B33EE9F635A0E3FD1F57FB074C0E52B5C7F56147A0C86') { throw 'This is another file than expected.' }
wsl --set-default-version 1
wsl --import score C:\score-linux $root --version 1
if ($LASTEXITCODE) { throw 'WSL does not work here.' }
$tests = (wsl -d score -- wslpath -u ("$PWD\tests" -replace '\\', '/')).Trim()
wsl -d score -u root -- bash -c "export DEBIAN_FRONTEND=noninteractive; apt-get update -q && apt-get install -qy --no-install-recommends openssh-server acl python3 sudo"
if ($LASTEXITCODE) { throw 'The packages could not be installed.' }
# The names of an EUC-KR server need a disk that takes every byte. Better to know now than after an hour.
wsl -d score -u root -- env PYTHONUTF8=1 python3 -c "import os,subprocess;os.mkdir('/raw');subprocess.run(['mount','-t','tmpfs','tmpfs','/raw'],check=True);open(b'/raw/'+bytes([0xc7,0xd1]),'w').close();print(os.listdir(b'/raw'));assert os.listdir(b'/raw')==[bytes([0xc7,0xd1])]"
if ($LASTEXITCODE) { throw 'No disk here can hold a name that is not UTF-8.' }
# holds the Linux side awake
Start-Process wsl -ArgumentList '-d', 'score', '-u', 'root', '--', 'sleep', '86400' -WindowStyle Hidden
wsl -d score -u root -- env TAC_THROWAWAY=1 TAC_NO_ACL=1 bash "$tests/sshd.sh" /tmp/tackeys
if ($LASTEXITCODE) { throw 'The servers did not start.' }
for ($i = 0; $i -lt 50; $i++) {
    try { $c = [Net.Sockets.TcpClient]::new('127.0.0.1', 2222); $c.Close(); Write-Host 'The server is there.'; exit 0 } catch { Start-Sleep -Milliseconds 200 }
}
throw 'The server does not answer.'
