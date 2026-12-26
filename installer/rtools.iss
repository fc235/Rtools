[Setup]
AppId={{0379E3F2-05B9-4399-98F4-F75D4145C395}
AppName=rtools
AppVersion={#AppVersion}
VersionInfoVersion={#AppVersion}.0
AppPublisher=fc235
AppPublisherURL=https://github.com/fc235/Rtools
AppUpdatesURL=https://github.com/fc235/Rtools/releases/latest
DefaultDirName={localappdata}\Programs\rtools
DisableProgramGroupPage=yes
SetupIconFile=..\assets\rtools.ico
UninstallDisplayIcon={app}\rtools.exe
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
OutputDir={#DistDir}
OutputBaseFilename=rtools-{#AppVersion}-x64-setup
Compression=lzma2
SolidCompression=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; Flags: unchecked

[Files]
Source: "{#DistDir}\rtools.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\rtools"; Filename: "{app}\rtools.exe"
Name: "{userdesktop}\rtools"; Filename: "{app}\rtools.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\rtools.exe"; Description: "启动 rtools"; Flags: nowait postinstall skipifsilent

[Messages]
SetupWindowTitle=安装 %1
ButtonBack=< 上一步(&B)
ButtonNext=下一步(&N) >
ButtonInstall=安装(&I)
ButtonCancel=取消
ButtonFinish=完成(&F)
ButtonBrowse=浏览(&B)...
ButtonWizardBrowse=浏览(&R)...
ButtonNewFolder=新建文件夹(&M)
ButtonOK=确定
ButtonYes=是(&Y)
ButtonNo=否(&N)
ExitSetupTitle=退出安装
ExitSetupMessage=安装尚未完成。确定要退出安装吗？
WizardSelectDir=选择安装位置
SelectDirDesc=将 [name] 安装到哪个文件夹？
SelectDirLabel3=安装程序将把 [name] 安装到以下文件夹。
SelectDirBrowseLabel=点击「下一步」继续，或点击「浏览」选择其他文件夹。
DiskSpaceMBLabel=至少需要 [mb] MB 可用磁盘空间。
BrowseDialogTitle=选择文件夹
BrowseDialogLabel=请选择一个文件夹，然后点击「确定」。
WizardSelectTasks=选择附加任务
SelectTasksDesc=安装 [name] 时还需要执行哪些任务？
SelectTasksLabel2=默认会创建开始菜单快捷方式。选择其他需要的任务，然后点击「下一步」。
WizardReady=准备安装
ReadyLabel1=即将在此电脑上安装 [name]。
ReadyLabel2a=点击「安装」继续，或点击「上一步」检查或更改设置。
ReadyLabel2b=点击「安装」继续。
ReadyMemoDir=安装位置
ReadyMemoTasks=附加任务
WizardPreparing=正在准备安装
PreparingDesc=正在准备安装 [name]。
ApplicationsFound=以下程序正在使用需要更新的文件。请先退出这些程序。
CloseApplications=自动关闭这些程序
DontCloseApplications=不关闭这些程序
WizardInstalling=正在安装
InstallingLabel=正在安装 [name]，请稍候。
StatusCreateDirs=正在创建文件夹…
StatusExtractFiles=正在解压文件…
StatusCreateIcons=正在创建快捷方式…
StatusCreateRegistryEntries=正在写入注册表…
StatusSavingUninstall=正在保存卸载信息…
StatusRunProgram=正在完成安装…
FinishedHeadingLabel=[name] 安装完成
FinishedLabel=已安装 [name]，可以从开始菜单启动。
ClickFinish=点击「完成」退出安装程序。
UninstallAppFullTitle=卸载 %1
ConfirmUninstall=确定要卸载 %1 吗？个人设置和插件将保留。
WizardUninstalling=正在卸载
UninstallStatusLabel=正在卸载 %1，请稍候。
StatusUninstalling=正在卸载 %1…
UninstalledAll=已卸载 %1。

[Code]
procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Command: String;
  RunKey: String;
begin
  if Step <> usPostUninstall then Exit;
  RunKey := 'Software\Microsoft\Windows\CurrentVersion\Run';
  if RegQueryStringValue(HKCU, RunKey, 'rtools', Command) then
    if Command = ExpandConstant('"{app}\rtools.exe" --background') then
      RegDeleteValue(HKCU, RunKey, 'rtools');
end;
