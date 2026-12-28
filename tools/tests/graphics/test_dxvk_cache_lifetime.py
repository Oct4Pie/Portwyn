"""Run the shipped DXVK cache writer with a batch that never fills."""
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]


class DxvkCacheLifetimeTests(unittest.TestCase):
    SOURCE = 'build/upstream/proton-exp11-candidate/dxvk'
    REVISION = '9e57fa0b2c5b495ba1c890017d659935e5f1df65'
    PATCH = '0024-dxvk-drain-partial-cache-batch.patch'

    def test_partial_writer_batch_reaches_disk_while_device_stays_alive(self):
        original = subprocess.check_output(['git','-C',str(ROOT/self.SOURCE),
            'show',self.REVISION+':src/dxvk/dxvk_shader_cache.cpp'],text=True)
        prelude = r'''
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <memory>
#include <mutex>
#include <queue>
#include <thread>
#include <vector>
template<typename T> using Rc=std::shared_ptr<T>;
template<typename T,size_t N> struct small_vector:std::vector<T> { small_vector(){this->reserve(N);} };
struct DxvkIrShader {};
namespace env { void setThreadName(const char*){} }
struct Logger { static void err(const char*){} };
struct File { void flush(){} };
class DxvkShaderCache {
public:
 std::mutex m_writeMutex, m_fileMutex, oracleMutex;
 std::condition_variable m_writeCond, oracle;
 std::queue<Rc<DxvkIrShader>> m_writeQueue;
 File m_binFile, m_lutFile;
 enum class Status { CacheDisabled }; Status m_status{};
 unsigned writes=0;
 bool writeShaderToCache(DxvkIrShader&) {
  std::lock_guard lock(oracleMutex); writes++; oracle.notify_all(); return true;
 }
 void runWriter();
};
'''
        control = r'''
int main(){
 DxvkShaderCache cache;
 cache.m_writeQueue.push(std::make_shared<DxvkIrShader>());
 std::thread worker([&]{cache.runWriter();});
 bool drained;
 {std::unique_lock lock(cache.oracleMutex);
  drained=cache.oracle.wait_for(lock,std::chrono::seconds(1),[&]{return cache.writes==1;});}
 {std::unique_lock lock(cache.m_writeMutex); cache.m_writeQueue.push(nullptr); cache.m_writeCond.notify_one();}
 worker.join();
 return drained?0:1;
}
'''
        with tempfile.TemporaryDirectory() as temporary:
            directory=Path(temporary)
            source=directory/'src/dxvk/dxvk_shader_cache.cpp';source.parent.mkdir(parents=True)
            source.write_text(original)
            subprocess.run(['git','apply',str(ROOT/'patches/proton-exp11'/self.PATCH)],cwd=directory,check=True)
            for phase,text,expected in [('before',original,1),('after',source.read_text(),0)]:
                start=text.index('  void DxvkShaderCache::runWriter()')
                method=text[start:text.index('\n  }',start)+4]
                code=directory/(phase+'.cpp');binary=directory/phase;code.write_text(prelude+method+control)
                subprocess.run(['c++','-std=c++17','-Wall','-Wextra','-Werror','-pthread',str(code),'-o',str(binary)],check=True)
                self.assertEqual(subprocess.run([str(binary)],timeout=5).returncode,expected)


if __name__ == '__main__':
    unittest.main()
