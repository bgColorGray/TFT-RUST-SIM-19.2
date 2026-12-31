using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

// inject_helper.exe <目标进程名(不带exe或带exe)> <DLL路径> [区域标识cn]
// 枚举所有匹配的 x64 进程，若模块列表里未包含目标 DLL 文件，则用远程 x64 LoadLibraryW 注入。
// 输出 INJECTED_PID=xx 表示本次新注入成功。
class IH {
 [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenProcess(int access, bool inherit, int pid);
 [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)] static extern IntPtr VirtualAllocEx(IntPtr h, IntPtr addr, int size, uint type, uint prot);
 [DllImport("kernel32.dll", SetLastError=true)] static extern bool WriteProcessMemory(IntPtr h, IntPtr addr, byte[] buf, int size, out int written);
 [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr CreateRemoteThread(IntPtr h, IntPtr attr, int stack, IntPtr start, IntPtr param, uint flags, out uint tid);
 [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr h, uint ms);
 [DllImport("kernel32.dll")] static extern bool GetExitCodeThread(IntPtr h, out uint code);
 [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
 [DllImport("kernel32.dll")] static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint pid);
 [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool Module32First(IntPtr s, ref MODULEENTRY32 me);
 [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool Module32Next(IntPtr s, ref MODULEENTRY32 me);
 [DllImport("kernel32.dll")] static extern bool ReadProcessMemory(IntPtr h, IntPtr a, byte[] b, int n, out int r);
 [DllImport("kernel32.dll")] static extern bool GetModuleFileNameExW(IntPtr h, IntPtr hMod, StringBuilder s, int n);

 [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct MODULEENTRY32 { public uint dwSize; public uint th32ModuleID; public uint th32ProcessID; public uint GlblcntUsage; public uint ProccntUsage; public IntPtr modBaseAddr; public uint modBaseSize; public IntPtr hModule; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=256)] public string szModule; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=260)] public string szExePath; }

 static IntPtr g_h;
 static long FindExportRva(string name){
   byte[] hdr=new byte[8192]; int r; ReadProcessMemory(g_h, IntPtr.Zero, hdr, 0, out r); // unused
   return 0;
 }
 static long FindExportRvaAt(long baseAddr, string name){
   byte[] hdr=new byte[8192]; int rr=0; ReadProcessMemory(g_h, (IntPtr)baseAddr, hdr, 8192, out rr);
   int pe=BitConverter.ToInt32(hdr,0x3c);
   int expRva=BitConverter.ToInt32(hdr, pe+24+112);
   byte[] exp=new byte[262144]; ReadProcessMemory(g_h, (IntPtr)(baseAddr+expRva), exp, exp.Length, out rr);
   int nn=BitConverter.ToInt32(exp,24);
   int aof=BitConverter.ToInt32(exp,28)-expRva, aon=BitConverter.ToInt32(exp,32)-expRva, aoo=BitConverter.ToInt32(exp,36)-expRva;
   for(int i=0;i<nn && i<4000;i++){
     if(aon+i*4+4>exp.Length) break;
     int nrva=BitConverter.ToInt32(exp,aon+i*4);
     if(nrva-expRva<0 || nrva-expRva+1>=exp.Length) continue;
     int end=Array.IndexOf(exp,(byte)0,nrva-expRva);
     string nm=Encoding.ASCII.GetString(exp,nrva-expRva,(end>nrva-expRva?end:nrva-expRva+20)-(nrva-expRva));
     if(nm==name){
       short ord=BitConverter.ToInt16(exp,aoo+i*2);
       return BitConverter.ToInt32(exp,aof+ord*4);
     }
   }
   return 0;
 }

 static void Main(string[] args){
   if(args.Length<2){ Console.WriteLine("usage: inject_helper target_exe_name dll_path"); return; }
   string targetName=Path.GetFileNameWithoutExtension(args[0]).ToLower();
   string dllPath=Path.GetFullPath(args[1]);
   if(!File.Exists(dllPath)){ Console.WriteLine("DLL_NOT_FOUND "+dllPath); return; }
   string dllLeaf=Path.GetFileName(dllPath).ToLower();

   Process[] procs=Process.GetProcessesByName(targetName);
   foreach(Process p in procs){
     IntPtr h=OpenProcess(0x1F0FFF,false,p.Id);
     if(h==IntPtr.Zero){ Console.WriteLine("OPEN_FAIL pid="+p.Id); continue; }
     g_h=h;
     long kbase=0; bool already=false;
     IntPtr snap=CreateToolhelp32Snapshot(0x18u,(uint)p.Id);
     MODULEENTRY32 me=new MODULEENTRY32(); me.dwSize=(uint)Marshal.SizeOf(typeof(MODULEENTRY32));
     if(Module32First(snap,ref me)){
       do {
         string mn=me.szModule.ToLower();
         if(mn==dllLeaf) already=true;
         // also match module path if module name is ccc.exe but renamed? check full path endswith
         if(mn.EndsWith("\\"+dllLeaf) || mn==dllLeaf) already=true;
         if(me.szExePath.ToLower().EndsWith("\\"+dllLeaf)) already=true;
         if(me.szModule.ToLower()=="kernel32.dll") kbase=me.modBaseAddr.ToInt64();
       } while(Module32Next(snap,ref me));
     }
     CloseHandle(snap);
     if(already){ Console.WriteLine("ALREADY_LOADED pid="+p.Id); CloseHandle(h); continue; }

     long llRva=FindExportRvaAt(kbase, "LoadLibraryW");
     long llAddr=kbase+llRva;
     if(llRva==0){ Console.WriteLine("LL_NOT_FOUND pid="+p.Id); CloseHandle(h); continue; }

     byte[] s=Encoding.Unicode.GetBytes(dllPath+"\0");
     IntPtr mem=VirtualAllocEx(h,IntPtr.Zero,s.Length,0x3000,0x40);
     int wr; WriteProcessMemory(h,mem,s,s.Length,out wr);
     uint tid; IntPtr th=CreateRemoteThread(h,IntPtr.Zero,0,(IntPtr)llAddr,mem,0,out tid);
     if(th==IntPtr.Zero){ Console.WriteLine("REMOTE_THREAD_FAIL pid="+p.Id+" err="+Marshal.GetLastWin32Error()); CloseHandle(h); continue; }
     WaitForSingleObject(th,20000);
     uint code=0; GetExitCodeThread(th,out code);
     CloseHandle(th); CloseHandle(h);
     if(code!=0){
       Console.WriteLine("INJECTED_PID="+p.Id+" HMODULE=0x"+code.ToString("X"));
     } else {
       Console.WriteLine("INJECT_ZERO pid="+p.Id);
     }
   }
 }
}
