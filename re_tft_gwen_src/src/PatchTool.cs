using System; using System.Diagnostics; using System.Runtime.InteropServices;
class P {
 [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(int a, bool b, int pid);
 [DllImport("kernel32.dll")] static extern bool ReadProcessMemory(IntPtr h, IntPtr addr, byte[] buf, int size, out int read);
 [DllImport("kernel32.dll")] static extern bool WriteProcessMemory(IntPtr h, IntPtr addr, byte[] buf, int size, out int written);
 [DllImport("kernel32.dll")] static extern bool VirtualProtectEx(IntPtr h, IntPtr addr, int size, int newprot, out int oldprot);
 static byte[] Hex(string s){ s=s.Replace(" ",""); byte[] b=new byte[s.Length/2]; for(int i=0;i<b.Length;i++) b[i]=Convert.ToByte(s.Substring(i*2,2),16); return b; }
 static int Main(string[] a){
   // args: procname offsetHex hexbytes [waitmatch_hex]
   var ps=Process.GetProcessesByName(a[0]); if(ps.Length==0){Console.WriteLine("noproc");return 1;}
   var p=ps[0]; long bas=p.MainModule.BaseAddress.ToInt64(); long off=Convert.ToInt64(a[1],16); long ea=bas+off;
   IntPtr h=OpenProcess(0x1F0FFF,false,p.Id); if(h==IntPtr.Zero){Console.WriteLine("openfail");return 2;}
   byte[] patch=Hex(a[2]); byte[] buf=new byte[64]; int rd; int old=0;
   if(a.Length>3){ byte[] want=Hex(a[3]); var sw=Stopwatch.StartNew();
     while(sw.ElapsedMilliseconds<8000){ ReadProcessMemory(h,(IntPtr)ea,buf,Math.Min(64,want.Length),out rd); bool ok=rd>=want.Length; if(ok) for(int i=0;i<want.Length;i++) if(buf[i]!=want[i]){ok=false;break;} if(ok) break; System.Threading.Thread.Sleep(50);} }
   ReadProcessMemory(h,(IntPtr)ea,buf,Math.Min(64,Math.Max(16,patch.Length)),out rd);
   string before=BitConverter.ToString(buf,0,Math.Min(rd,16));
   VirtualProtectEx(h,(IntPtr)ea,patch.Length,0x40,out old);
   int wr; bool w=WriteProcessMemory(h,(IntPtr)ea,patch,patch.Length,out wr);
   ReadProcessMemory(h,(IntPtr)ea,buf,Math.Min(64,Math.Max(16,patch.Length)),out rd);
   Console.WriteLine("base="+bas.ToString("X")+" ea="+ea.ToString("X")+" before="+before+" ok="+w+" wr="+wr+" after="+BitConverter.ToString(buf,0,Math.Min(rd,16)));
   return 0;
 }
}
