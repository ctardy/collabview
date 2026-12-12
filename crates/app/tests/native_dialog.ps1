# Boites natives de l'application pour les e2e (crates/app/tests/e2e.rs),
# par UI Automation (.NET Framework de Windows PowerShell 5.1 :
# UIAutomationClient, UIAutomationTypes ; aucune dependance ajoutee).
# WebDriver ne pilote pas ces boites (TaskDialog de Windows ouvertes par
# Rust via tauri-plugin-dialog et rfd, ENF-SEC-008) : ce script les
# retrouve par le processus de l'application et leur titre, lit leur texte
# et clique un bouton.
#
# Arbre UI Automation constate le 2026-12-12 (Windows 11, rfd 0.18) : la
# boite est une fenetre `#32770` rattachee a la fenetre principale ; son
# message est l'element `ContentText` ; ses boutons sont des `CCPushButton`
# d'AutomationId `CommandButton_<id>`. Le client UI Automation de .NET les
# expose en `Pane` sans InvokePattern : le clic passe donc par le message
# documente de la TaskDialog, TDM_CLICK_BUTTON (WM_USER + 102, wParam =
# identifiant du bouton), poste a la fenetre `#32770`. La fermeture sans
# choix passe par le WindowPattern de cette fenetre (comme la croix).
#
# Fichier en ASCII (Windows PowerShell lit un .ps1 sans BOM dans la page de
# code du systeme) ; les textes attendus restent dans le test Rust. Sortie
# en UTF-8 (JSON sur une ligne). Tout echec sort avec un code non nul et
# un message sur la sortie d'erreur, jamais en silence.
#
# Operations (-Op) :
#   wait     : attend une boite de titre -Title (au plus -TimeoutMs), puis
#              ecrit {title, message, buttons} ;
#   absent   : echoue si une boite de titre -Title est ouverte ;
#   click    : clique le bouton -Button de la boite -Title, puis attend
#              sa fermeture ;
#   dismiss  : ferme la boite -Title sans choix, puis attend sa fermeture ;
#   close    : demande la fermeture de la fenetre principale -Title
#              (WindowPattern.Close : WM_CLOSE, comme la croix) ;
#   gone     : attend la fin de tous les processus -Process.
param(
    [Parameter(Mandatory = $true)] [string] $Op,
    [Parameter(Mandatory = $true)] [string] $Process,
    [string] $Title = '',
    [string] $Button = '',
    [int] $TimeoutMs = 20000
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$AE = [System.Windows.Automation.AutomationElement]
$Scope = [System.Windows.Automation.TreeScope]
$CT = [System.Windows.Automation.ControlType]
$Deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)

function New-Cond($property, $value) {
    New-Object System.Windows.Automation.PropertyCondition($property, $value)
}

# Fenetres de premier niveau des processus -Process, et leurs fenetres
# filles directes (la boite est rattachee a la fenetre principale).
function Get-AppWindows {
    $out = @()
    foreach ($p in @(Get-Process -Name $Process -ErrorAction SilentlyContinue)) {
        $tops = $AE::RootElement.FindAll($Scope::Children, (New-Cond $AE::ProcessIdProperty $p.Id))
        foreach ($top in $tops) {
            $out += $top
            $kids = $top.FindAll($Scope::Children, (New-Cond $AE::ControlTypeProperty $CT::Window))
            foreach ($k in $kids) { $out += $k }
        }
    }
    $out
}

function Find-Window([string] $name) {
    $found = @(@(Get-AppWindows) | Where-Object { $_.Current.Name -ceq $name })
    if ($found.Count -gt 1) { throw "$($found.Count) fenetres de titre '$name'" }
    if ($found.Count -eq 1) { return $found[0] }
    return $null
}

function Wait-Window([string] $name) {
    while ($true) {
        $w = Find-Window $name
        if ($null -ne $w) { return $w }
        if ([DateTime]::UtcNow -ge $Deadline) {
            $seen = (@(Get-AppWindows) | ForEach-Object { "'" + $_.Current.Name + "' (" + $_.Current.ClassName + ")" }) -join ', '
            throw "aucune fenetre '$name' du processus $Process en $TimeoutMs ms ; fenetres vues : $seen"
        }
        Start-Sleep -Milliseconds 100
    }
}

# Attend la fermeture de cette fenetre-ci (par son handle : une boite
# suivante peut porter le meme titre).
function Wait-Closed($w) {
    $name = $w.Current.Name
    $hwnd = $w.Current.NativeWindowHandle
    while (@(@(Get-AppWindows) | Where-Object { $_.Current.NativeWindowHandle -eq $hwnd }).Count -gt 0) {
        if ([DateTime]::UtcNow -ge $Deadline) { throw "boite '$name' encore ouverte apres $TimeoutMs ms" }
        Start-Sleep -Milliseconds 100
    }
}

# Boutons de la TaskDialog, dans l'ordre de l'arbre (ordre affiche).
function Get-Buttons($w) {
    @($w.FindAll($Scope::Descendants, (New-Cond $AE::ClassNameProperty 'CCPushButton')))
}

function Describe($w) {
    $content = @($w.FindAll($Scope::Descendants, (New-Cond $AE::AutomationIdProperty 'ContentText')))
    if ($content.Count -ne 1) { throw "$($content.Count) element(s) ContentText dans '$($w.Current.Name)'" }
    $buttons = @(Get-Buttons $w | ForEach-Object { $_.Current.Name })
    [ordered]@{ title = $w.Current.Name; message = $content[0].Current.Name; buttons = $buttons } | ConvertTo-Json -Compress
}

switch ($Op) {
    'wait' {
        Describe (Wait-Window $Title)
    }
    'absent' {
        $w = Find-Window $Title
        if ($null -ne $w) { throw "boite '$Title' ouverte : $(Describe $w)" }
        '{}'
    }
    'click' {
        $w = Wait-Window $Title
        $match = @(Get-Buttons $w | Where-Object { $_.Current.Name -ceq $Button })
        if ($match.Count -ne 1) { throw "$($match.Count) bouton(s) '$Button' dans '$Title' : $(Describe $w)" }
        $aid = $match[0].Current.AutomationId
        if ($aid -notmatch '^CommandButton_(\d+)$') { throw "identifiant du bouton '$Button' illisible : '$aid'" }
        $id = [int]$Matches[1]
        Add-Type -Namespace CollabviewE2e -Name User32 -MemberDefinition '[DllImport("user32.dll", SetLastError = true)] public static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);'
        $TDM_CLICK_BUTTON = 0x0400 + 102
        $hwnd = [IntPtr]$w.Current.NativeWindowHandle
        if (-not [CollabviewE2e.User32]::PostMessageW($hwnd, $TDM_CLICK_BUTTON, [IntPtr]$id, [IntPtr]::Zero)) {
            throw "TDM_CLICK_BUTTON refuse : erreur Win32 $([System.Runtime.InteropServices.Marshal]::GetLastWin32Error())"
        }
        Wait-Closed $w
        '{}'
    }
    'dismiss' {
        $w = Wait-Window $Title
        $w.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
        Wait-Closed $w
        '{}'
    }
    'close' {
        $w = Wait-Window $Title
        $w.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
        '{}'
    }
    'gone' {
        while (@(Get-Process -Name $Process -ErrorAction SilentlyContinue).Count -gt 0) {
            if ([DateTime]::UtcNow -ge $Deadline) { throw "processus $Process encore actif apres $TimeoutMs ms" }
            Start-Sleep -Milliseconds 100
        }
        '{}'
    }
    default { throw "operation inconnue : $Op" }
}
