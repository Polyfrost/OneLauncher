set OUT=..\%1
set OBJ=..\obj_%1
mkdir %OBJ%
set M=modules\lwjgl
set C=%M%\core\src\main\c
set G=%M%\core\src\generated\c
set FFI=/I%C%\libffi\x86
if "%ARCH%"=="arm64" set FFI=/I%C%\libffi\aarch64
if "%ARCH%"=="x64" set FFI=%FFI% /DX86_WIN64
if "%ARCH%"=="x86" set FFI=%FFI% /DX86_WIN32
set DEF=
if "%ARCH%"=="x86" set DEF=/DEF:..\lwjgl.def
set SRC=
for %%f in (%C%\*.c) do if /i not "%%~nxf"=="org_lwjgl_system_SharedLibraryUtil.c" call set SRC=%%SRC%% %%f
cl /c /EHsc /O2 /GL /GR- /GS- /MT /MP /W2 /nologo /DNDEBUG /DLWJGL_WINDOWS /DLWJGL_%ARCH% /Fo%OBJ%\ "/I%JAVA_HOME%\include" "/I%JAVA_HOME%\include\win32" /I%C% /I%C%\windows /I%C%\libffi %FFI% %SRC% %G%\*.c %G%\windows\*.c %M%\jawt\src\generated\c\*.c || exit /b 1
cl /LD /nologo /Fe:%OUT%\lwjgl.dll %OBJ%\*.obj ..\libffi.lib /link /OPT:REF,ICF /DLL /LTCG %DEF% || exit /b 1
exit /b 0
