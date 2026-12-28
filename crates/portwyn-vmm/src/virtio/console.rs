use std::collections::VecDeque;

use anyhow::{Context, Result, bail};

use super::{Descriptor, DescriptorChain, GuestAddressSpace, MmioAction, MmioTransport};

const DEVICE_ID: u32 = 3;
const QUEUE_SIZE: u16 = 64;
const PORT_COUNT: usize = 3;
const QUEUE_COUNT: usize = (PORT_COUNT + 1) * 2;
const VIRTIO_CONSOLE_F_MULTIPORT: u64 = 1 << 1;
const MAX_PORT_BYTES: usize = 1024 * 1024;

const DEVICE_READY: u16 = 0;
const DEVICE_ADD: u16 = 1;
const PORT_READY: u16 = 3;
const CONSOLE_PORT: u16 = 4;
const PORT_OPEN: u16 = 6;
const PORT_NAME: u16 = 7;

#[derive(Debug)]
pub(crate) struct ConsoleDevice {
    recovery: Option<crate::developer_console::ConsoleSocket>,
    transport: MmioTransport,
    receive_buffers: [VecDeque<DescriptorChain>; PORT_COUNT],
    pending_input: [VecDeque<u8>; PORT_COUNT],
    output: [Vec<u8>; PORT_COUNT],
    control_receive_buffers: VecDeque<DescriptorChain>,
    pending_control: VecDeque<Vec<u8>>,
    /// Queues whose last service hit the per-notify budget.
    backlog: [bool; QUEUE_COUNT],
    ports_added: [bool; PORT_COUNT],
    ports_ready: [bool; PORT_COUNT],
    guest_open: [bool; PORT_COUNT],
}

impl ConsoleDevice {
    pub(crate) fn new() -> Self {
        Self {
            recovery: None,
            transport: MmioTransport::new(
                DEVICE_ID,
                VIRTIO_CONSOLE_F_MULTIPORT,
                &[QUEUE_SIZE; QUEUE_COUNT],
            ),
            receive_buffers: std::array::from_fn(|_| VecDeque::new()),
            pending_input: std::array::from_fn(|_| VecDeque::new()),
            output: std::array::from_fn(|_| Vec::new()),
            control_receive_buffers: VecDeque::new(),
            pending_control: VecDeque::new(),
            backlog: [false; QUEUE_COUNT],
            ports_added: [false; PORT_COUNT],
            ports_ready: [false; PORT_COUNT],
            guest_open: [false; PORT_COUNT],
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn with_recovery(path: &std::path::Path) -> Result<Self> {
        let mut device = Self::new();
        device.recovery = Some(crate::developer_console::ConsoleSocket::bind(path)?);
        Ok(device)
    }

    /// Called on every device-loop pass: finishes queues left over by the
    /// per-notify budget, then exchanges recovery console bytes.
    #[cfg(target_os = "macos")]
    pub(crate) fn poll_recovery(&mut self, memory: &mut impl GuestAddressSpace) -> Result<()> {
        self.drain_backlog(memory)?;
        if self.recovery.is_some() {
            let output = self.take_output(2)?;
            let input = self
                .recovery
                .as_mut()
                .expect("checked recovery")
                .poll(&output)?;
            if !input.is_empty() {
                self.queue_input(2, &input, memory)?;
            }
        }
        Ok(())
    }

    pub(crate) fn read(&self, offset: u64, size: usize) -> Result<u64> {
        if offset < 0x100 {
            return Ok(u64::from(self.transport.read(offset, size)?));
        }
        let config = console_config(if self.recovery.is_some() { 3 } else { 2 });
        read_config(&config, offset - 0x100, size)
    }

    pub(crate) fn write(
        &mut self,
        offset: u64,
        size: usize,
        value: u64,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        if offset >= 0x100 {
            if offset == 0x108 && matches!(size, 1 | 2 | 4) {
                // Emergency console bytes are guest output too.
                crate::hvf::write_console(&value.to_le_bytes()[..1]);
                return Ok(());
            }
            self.transport
                .warn_bad_request(&"virtio console configuration is read-only except for emerg_wr");
            return Ok(());
        }
        match self.transport.guest_write(offset, size, value) {
            MmioAction::None => {}
            MmioAction::Reset => self.reset(),
            MmioAction::Notify(queue_index) => self.process_queue(queue_index, memory)?,
        }
        self.service_receive_queues(memory)
    }

    pub(crate) fn queue_input(
        &mut self,
        port: usize,
        bytes: &[u8],
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        let pending = self
            .pending_input
            .get_mut(port)
            .with_context(|| format!("virtio console port {port} does not exist"))?;
        if pending.len().saturating_add(bytes.len()) > MAX_PORT_BYTES {
            bail!("virtio console port {port} input exceeds {MAX_PORT_BYTES} buffered bytes");
        }
        pending.extend(bytes);
        self.service_receive_queues(memory)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn control_input_pending(&self) -> bool {
        !self.pending_input[1].is_empty()
    }

    /// Input Linux has not taken yet.
    #[cfg(test)]
    pub(crate) fn take_queued_input(&mut self, port: usize) -> Vec<u8> {
        self.pending_input[port].drain(..).collect()
    }

    pub(crate) fn take_output(&mut self, port: usize) -> Result<Vec<u8>> {
        let output = self
            .output
            .get_mut(port)
            .with_context(|| format!("virtio console port {port} does not exist"))?;
        Ok(std::mem::take(output))
    }

    pub(crate) fn guest_open(&self, port: usize) -> bool {
        self.guest_open.get(port).copied().unwrap_or(false)
    }

    pub(crate) fn interrupt_line(&self) -> std::sync::Arc<super::InterruptLine> {
        std::sync::Arc::clone(self.transport.interrupt_line())
    }

    /// Serve at most one queue size of chains per notify, so a driver that
    /// keeps republishing cannot hold the device loop. Leftovers are served
    /// on the next device-loop pass.
    fn process_queue(
        &mut self,
        queue_index: u16,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        let drained = match queue_index {
            0 => {
                collect_receive_chains(&mut self.transport, memory, 0, &mut self.receive_buffers[0])
            }
            1 => self.consume_port_output(0, memory),
            2 => collect_receive_chains(
                &mut self.transport,
                memory,
                2,
                &mut self.control_receive_buffers,
            ),
            3 => self.consume_control_output(memory),
            4 => {
                collect_receive_chains(&mut self.transport, memory, 4, &mut self.receive_buffers[1])
            }
            5 => self.consume_port_output(1, memory),
            6 if self.recovery.is_some() => {
                collect_receive_chains(&mut self.transport, memory, 6, &mut self.receive_buffers[2])
            }
            7 if self.recovery.is_some() => self.consume_port_output(2, memory),
            _ => bail!("virtio console queue {queue_index} does not exist"),
        }?;
        self.backlog[usize::from(queue_index)] = !drained;
        Ok(())
    }

    #[cfg(any(target_os = "macos", test))]
    fn drain_backlog(&mut self, memory: &mut impl GuestAddressSpace) -> Result<()> {
        if !self.backlog.contains(&true) {
            return Ok(());
        }
        for queue_index in 0..QUEUE_COUNT {
            if !self.backlog[queue_index] {
                continue;
            }
            let queue_index = u16::try_from(queue_index).expect("queue count fits u16");
            if self.transport.queue_ready(queue_index)? {
                self.process_queue(queue_index, memory)?;
            } else {
                self.backlog[usize::from(queue_index)] = false;
            }
        }
        self.service_receive_queues(memory)
    }

    fn consume_port_output(
        &mut self,
        port: usize,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<bool> {
        let queue_index = port_queue(port, true)?;
        for _ in 0..notify_budget(&mut self.transport, queue_index)? {
            let Some(chain) = self
                .transport
                .queue_mut(queue_index)?
                .pop_available(memory)?
            else {
                return Ok(true);
            };
            let before = self.output[port].len();
            if let Err(error) = validate_direction(&chain, false).and_then(|()| {
                append_descriptors(memory, &chain.descriptors, &mut self.output[port])
            }) {
                self.output[port].truncate(before);
                self.transport.warn_bad_request(&error);
            }
            self.transport
                .complete_request(memory, queue_index, chain.head, 0)?;
        }
        Ok(false)
    }

    fn consume_control_output(&mut self, memory: &mut impl GuestAddressSpace) -> Result<bool> {
        for _ in 0..notify_budget(&mut self.transport, 3)? {
            let Some(chain) = self.transport.queue_mut(3)?.pop_available(memory)? else {
                return Ok(true);
            };
            let event = validate_direction(&chain, false).and_then(|()| {
                anyhow::ensure!(
                    descriptor_capacity(&chain.descriptors)? == 8,
                    "virtio console control transmit packet must be 8 bytes"
                );
                let mut bytes = [0; 8];
                super::queue::read_descriptor_prefix(memory, &chain.descriptors, &mut bytes)?;
                ControlEvent::decode(&bytes)
            });
            if let Err(error) = event.and_then(|event| self.handle_control_event(event)) {
                self.transport.warn_bad_request(&error);
            }
            self.transport.complete_request(memory, 3, chain.head, 0)?;
        }
        Ok(false)
    }

    fn handle_control_event(&mut self, event: ControlEvent) -> Result<()> {
        match event.event {
            DEVICE_READY if event.value == 1 => {
                for port in 0..if self.recovery.is_some() { 3 } else { 2 } {
                    if !self.ports_added[port] {
                        self.queue_control(
                            u32::try_from(port).expect("port count fits u32"),
                            DEVICE_ADD,
                            0,
                            &[],
                        );
                        self.ports_added[port] = true;
                    }
                }
            }
            PORT_READY if event.value == 1 => {
                let port = port_index(event.id)?;
                if !self.ports_added[port] {
                    bail!("guest reported unannounced virtio console port {port} ready");
                }
                if !self.ports_ready[port] {
                    let name = match port {
                        0 => b"org.portwyn.console".as_slice(),
                        1 => b"org.portwyn.control".as_slice(),
                        _ => b"org.portwyn.recovery".as_slice(),
                    };
                    self.queue_control(event.id, PORT_NAME, 0, name);
                    self.queue_control(event.id, CONSOLE_PORT, 1, &[]);
                    self.queue_control(event.id, PORT_OPEN, 1, &[]);
                    self.ports_ready[port] = true;
                }
            }
            PORT_OPEN => {
                let port = port_index(event.id)?;
                self.guest_open[port] = event.value != 0;
            }
            DEVICE_READY | PORT_READY => {
                bail!(
                    "guest rejected virtio console event {} for port {}",
                    event.event,
                    event.id
                );
            }
            other => bail!("unsupported guest virtio console control event {other}"),
        }
        Ok(())
    }

    fn queue_control(&mut self, id: u32, event: u16, value: u16, trailing: &[u8]) {
        let mut bytes = ControlEvent { id, event, value }.encode().to_vec();
        bytes.extend_from_slice(trailing);
        self.pending_control.push_back(bytes);
    }

    fn service_receive_queues(&mut self, memory: &mut impl GuestAddressSpace) -> Result<()> {
        while !self.control_receive_buffers.is_empty() && !self.pending_control.is_empty() {
            let chain = self
                .control_receive_buffers
                .pop_front()
                .expect("checked non-empty control receive buffers");
            let packet = self
                .pending_control
                .front()
                .expect("checked non-empty pending control packets");
            let written = match write_chain(memory, &chain, packet) {
                Ok(written) => {
                    self.pending_control.pop_front();
                    written
                }
                Err(error) => {
                    self.transport.warn_bad_request(&error);
                    0
                }
            };
            self.transport
                .complete_request(memory, 2, chain.head, written)?;
        }

        for port in 0..PORT_COUNT {
            while !self.pending_input[port].is_empty() {
                let Some(chain) = self.receive_buffers[port].pop_front() else {
                    break;
                };
                let response = descriptor_capacity(&chain.descriptors).and_then(|capacity| {
                    anyhow::ensure!(capacity != 0, "virtio console receive buffer is empty");
                    let bytes: Vec<u8> = self.pending_input[port]
                        .iter()
                        .take(capacity)
                        .copied()
                        .collect();
                    write_chain(memory, &chain, &bytes)
                });
                let written = match response {
                    Ok(written) => {
                        self.pending_input[port].drain(..written as usize);
                        written
                    }
                    Err(error) => {
                        self.transport.warn_bad_request(&error);
                        0
                    }
                };
                let queue_index = port_queue(port, false)?;
                self.transport
                    .complete_request(memory, queue_index, chain.head, written)?;
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        for buffers in &mut self.receive_buffers {
            buffers.clear();
        }
        for pending in &mut self.pending_input {
            pending.clear();
        }
        for output in &mut self.output {
            output.clear();
        }
        self.control_receive_buffers.clear();
        self.pending_control.clear();
        self.backlog = [false; QUEUE_COUNT];
        self.ports_added = [false; PORT_COUNT];
        self.ports_ready = [false; PORT_COUNT];
        self.guest_open = [false; PORT_COUNT];
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ControlEvent {
    id: u32,
    event: u16,
    value: u16,
}

impl ControlEvent {
    fn encode(self) -> [u8; 8] {
        let mut bytes = [0_u8; 8];
        bytes[0..4].copy_from_slice(&self.id.to_le_bytes());
        bytes[4..6].copy_from_slice(&self.event.to_le_bytes());
        bytes[6..8].copy_from_slice(&self.value.to_le_bytes());
        bytes
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 8 {
            bail!("virtio console control packet is shorter than 8 bytes");
        }
        Ok(Self {
            id: u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            event: u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
            value: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
        })
    }
}

/// Chains one notify may serve: the negotiated queue size.
fn notify_budget(transport: &mut MmioTransport, queue_index: u16) -> Result<usize> {
    let queue = transport.queue_mut(queue_index)?;
    anyhow::ensure!(
        queue.ready(),
        "virtio console queue {queue_index} is not ready"
    );
    Ok(usize::from(queue.size()))
}

/// Park device-writable chains until host data arrives. A driver cannot have
/// more chains outstanding than the queue size, nor one head twice, so a
/// chain breaking either rule is dropped instead of retained. Returns whether
/// the ring was emptied within the per-notify budget.
fn collect_receive_chains(
    transport: &mut MmioTransport,
    memory: &mut impl GuestAddressSpace,
    queue_index: u16,
    retained: &mut VecDeque<DescriptorChain>,
) -> Result<bool> {
    let budget = notify_budget(transport, queue_index)?;
    for _ in 0..budget {
        let Some(chain) = transport.queue_mut(queue_index)?.pop_available(memory)? else {
            return Ok(true);
        };
        if let Err(error) = validate_direction(&chain, true) {
            transport.warn_bad_request(&error);
            transport.complete_request(memory, queue_index, chain.head, 0)?;
        } else if retained.len() >= budget || retained.iter().any(|held| held.head == chain.head) {
            transport.warn_bad_request(&anyhow::anyhow!(
                "virtio console queue {queue_index} reused outstanding descriptor head {}",
                chain.head
            ));
        } else {
            retained.push_back(chain);
        }
    }
    Ok(false)
}

fn console_config(port_count: u32) -> [u8; 12] {
    let mut config = [0_u8; 12];
    config[4..8].copy_from_slice(&port_count.to_le_bytes());
    config
}

fn read_config(config: &[u8], offset: u64, size: usize) -> Result<u64> {
    if !matches!(size, 1 | 2 | 4) || !offset.is_multiple_of(size as u64) {
        bail!("invalid virtio console config access: offset={offset:#x}, size={size}");
    }
    let start: usize = offset
        .try_into()
        .context("config offset does not fit usize")?;
    let end = start.checked_add(size).context("config range overflows")?;
    if end > config.len() {
        bail!("virtio console config read exceeds device configuration");
    }
    let mut value = [0_u8; 8];
    value[..size].copy_from_slice(&config[start..end]);
    Ok(u64::from_le_bytes(value))
}

fn port_queue(port: usize, transmit: bool) -> Result<u16> {
    if port >= PORT_COUNT {
        bail!("virtio console port {port} does not exist");
    }
    let base = if port == 0 { 0 } else { 4 + (port - 1) * 2 };
    u16::try_from(base + usize::from(transmit)).context("console queue index does not fit u16")
}

fn port_index(id: u32) -> Result<usize> {
    let port: usize = id
        .try_into()
        .context("console port ID does not fit usize")?;
    if port >= PORT_COUNT {
        bail!("virtio console control event names unknown port {id}");
    }
    Ok(port)
}

fn validate_direction(chain: &DescriptorChain, writable: bool) -> Result<()> {
    if chain.descriptors.is_empty() {
        bail!("virtio console descriptor chain is empty");
    }
    if chain
        .descriptors
        .iter()
        .any(|descriptor| descriptor.writable != writable)
    {
        bail!(
            "virtio console {} queue has a descriptor with the wrong direction",
            if writable { "receive" } else { "transmit" }
        );
    }
    Ok(())
}

fn descriptor_capacity(descriptors: &[Descriptor]) -> Result<usize> {
    descriptors.iter().try_fold(0_usize, |total, descriptor| {
        let length: usize = descriptor.length.try_into()?;
        let total = total
            .checked_add(length)
            .context("descriptor length overflow")?;
        if total > MAX_PORT_BYTES {
            bail!("virtio console chain exceeds {MAX_PORT_BYTES} bytes");
        }
        Ok(total)
    })
}

fn append_descriptors(
    memory: &impl GuestAddressSpace,
    descriptors: &[Descriptor],
    output: &mut Vec<u8>,
) -> Result<()> {
    let bytes = descriptor_capacity(descriptors)?;
    if output.len().saturating_add(bytes) > MAX_PORT_BYTES {
        bail!("virtio console output exceeds {MAX_PORT_BYTES} buffered bytes");
    }
    let start = output.len();
    output.resize(start + bytes, 0);
    let mut offset = start;
    for descriptor in descriptors {
        let length: usize = descriptor.length.try_into()?;
        memory.read(descriptor.address, &mut output[offset..offset + length])?;
        offset += length;
    }
    Ok(())
}

fn write_chain(
    memory: &mut impl GuestAddressSpace,
    chain: &DescriptorChain,
    bytes: &[u8],
) -> Result<u32> {
    if descriptor_capacity(&chain.descriptors)? < bytes.len() {
        bail!("virtio console receive chain is too short for queued data");
    }
    let mut consumed = 0;
    for descriptor in &chain.descriptors {
        if consumed == bytes.len() {
            break;
        }
        let length: usize = descriptor.length.try_into()?;
        let count = length.min(bytes.len() - consumed);
        memory.write(descriptor.address, &bytes[consumed..consumed + count])?;
        consumed += count;
    }
    u32::try_from(consumed).context("virtio console used length exceeds u32")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_event_uses_little_endian_wire_format() {
        let event = ControlEvent {
            id: 0x0102_0304,
            event: 0x0506,
            value: 0x0708,
        };
        assert_eq!(
            event.encode(),
            [0x04, 0x03, 0x02, 0x01, 0x06, 0x05, 0x08, 0x07]
        );
        assert_eq!(ControlEvent::decode(&event.encode()).unwrap(), event);
    }

    #[test]
    fn exposes_two_ports_in_device_configuration() {
        let device = ConsoleDevice::new();
        assert_eq!(device.read(0x104, 4).unwrap(), 2);
    }

    const QUEUE_ENTRIES: u16 = 4;

    /// Guest RAM; a completion on `republish` makes the driver publish the
    /// same head again, as a looping or hostile driver would.
    struct TestMemory {
        bytes: Vec<u8>,
        republish: Option<u16>,
    }

    impl GuestAddressSpace for TestMemory {
        fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
            let start = usize::try_from(address)?;
            bytes.copy_from_slice(&self.bytes[start..start + bytes.len()]);
            Ok(())
        }

        fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
            let start = usize::try_from(address)?;
            self.bytes[start..start + bytes.len()].copy_from_slice(bytes);
            if let Some(queue) = self.republish
                && address == layout(queue).2 + 2
            {
                publish(self, queue, 0);
            }
            Ok(())
        }
    }

    /// Descriptor table, driver ring and device ring of a queue.
    fn layout(queue: u16) -> (u64, u64, u64) {
        let base = 0x1000 * (u64::from(queue) + 1);
        (base, base + 0x400, base + 0x800)
    }

    fn device_with_queues(queues: &[u16]) -> (ConsoleDevice, TestMemory) {
        let mut memory = TestMemory {
            bytes: vec![0; 0x20000],
            republish: None,
        };
        let mut device = ConsoleDevice::new();
        for &queue in queues {
            let (descriptors, driver, used) = layout(queue);
            let split = device.transport.queue_mut(queue).unwrap();
            split.set_size(u32::from(QUEUE_ENTRIES)).unwrap();
            split
                .set_descriptor_low(descriptors.try_into().unwrap())
                .unwrap();
            split.set_driver_low(driver.try_into().unwrap()).unwrap();
            split.set_device_low(used.try_into().unwrap()).unwrap();
            split.set_ready(1).unwrap();
            let writable = matches!(queue, 0 | 2 | 4 | 6);
            for head in 0..QUEUE_ENTRIES {
                let mut descriptor = [0_u8; 16];
                let buffer = 0x10000 + u64::from(queue) * 0x1000 + u64::from(head) * 0x100;
                descriptor[0..8].copy_from_slice(&buffer.to_le_bytes());
                let length: u32 = if writable { 0x100 } else { 8 };
                descriptor[8..12].copy_from_slice(&length.to_le_bytes());
                descriptor[12..14]
                    .copy_from_slice(&u16::from(writable).wrapping_mul(2).to_le_bytes());
                memory
                    .write(descriptors + u64::from(head) * 16, &descriptor)
                    .unwrap();
            }
        }
        (device, memory)
    }

    fn read_u16(memory: &TestMemory, address: u64) -> u16 {
        let mut bytes = [0; 2];
        memory.read(address, &mut bytes).unwrap();
        u16::from_le_bytes(bytes)
    }

    /// Put `head` in the next driver-ring slot and publish it.
    fn publish(memory: &mut TestMemory, queue: u16, head: u16) {
        let (_, driver, _) = layout(queue);
        let index = read_u16(memory, driver + 2);
        let slot = driver + 4 + u64::from(index % QUEUE_ENTRIES) * 2;
        let start = usize::try_from(slot).unwrap();
        memory.bytes[start..start + 2].copy_from_slice(&head.to_le_bytes());
        let start = usize::try_from(driver + 2).unwrap();
        memory.bytes[start..start + 2].copy_from_slice(&index.wrapping_add(1).to_le_bytes());
    }

    fn used_index(memory: &TestMemory, queue: u16) -> u16 {
        read_u16(memory, layout(queue).2 + 2)
    }

    #[test]
    fn receive_queues_retain_each_head_once_and_never_more_than_the_ring() {
        let (mut device, mut memory) = device_with_queues(&[4]);
        for _ in 0..100 {
            publish(&mut memory, 4, 0);
            device.process_queue(4, &mut memory).unwrap();
        }
        assert_eq!(device.receive_buffers[1].len(), 1);
        for head in 1..QUEUE_ENTRIES {
            publish(&mut memory, 4, head);
        }
        device.process_queue(4, &mut memory).unwrap();
        publish(&mut memory, 4, 2);
        device.process_queue(4, &mut memory).unwrap();
        assert_eq!(device.receive_buffers[1].len(), usize::from(QUEUE_ENTRIES));

        // Retained buffers still carry host input, one chain per message.
        device.queue_input(1, b"hello", &mut memory).unwrap();
        assert_eq!(used_index(&memory, 4), 1);
        assert_eq!(&memory.bytes[0x14000..0x14005], b"hello");
        assert_eq!(device.receive_buffers[1].len(), 3);
    }

    #[test]
    fn input_the_guest_does_not_read_is_bounded() {
        let (mut device, mut memory) = device_with_queues(&[]);
        device
            .queue_input(1, &vec![1; MAX_PORT_BYTES], &mut memory)
            .unwrap();
        assert!(device.queue_input(1, &[2], &mut memory).is_err());
        assert_eq!(device.take_queued_input(1), vec![1; MAX_PORT_BYTES]);
    }

    #[test]
    fn control_handshake_uses_retained_control_buffers() {
        let (mut device, mut memory) = device_with_queues(&[2, 3]);
        for head in 0..QUEUE_ENTRIES {
            publish(&mut memory, 2, head);
        }
        device.process_queue(2, &mut memory).unwrap();
        let ready = ControlEvent {
            id: 0,
            event: DEVICE_READY,
            value: 1,
        };
        memory.write(0x13000, &ready.encode()).unwrap();
        publish(&mut memory, 3, 0);
        device.process_queue(3, &mut memory).unwrap();
        device.service_receive_queues(&mut memory).unwrap();
        assert_eq!(used_index(&memory, 3), 1);
        assert_eq!(used_index(&memory, 2), 2);
        let mut added = [0; 8];
        memory.read(0x12000, &mut added).unwrap();
        assert_eq!(ControlEvent::decode(&added).unwrap().event, DEVICE_ADD);
        assert_eq!(device.control_receive_buffers.len(), 2);
    }

    #[test]
    fn a_notify_serves_at_most_one_ring_and_the_rest_waits_for_the_loop() {
        let (mut device, mut memory) = device_with_queues(&[5]);
        memory.write(0x16000, b"12345678").unwrap();
        memory.republish = Some(5);
        publish(&mut memory, 5, 0);
        device.process_queue(5, &mut memory).unwrap();
        assert_eq!(used_index(&memory, 5), QUEUE_ENTRIES);
        assert!(device.backlog[5]);
        device.drain_backlog(&mut memory).unwrap();
        assert_eq!(used_index(&memory, 5), 2 * QUEUE_ENTRIES);

        memory.republish = None;
        device.drain_backlog(&mut memory).unwrap();
        assert!(!device.backlog[5]);
        // The chain republished by the last completion above.
        assert_eq!(used_index(&memory, 5), 2 * QUEUE_ENTRIES + 1);
        assert_eq!(
            device.output[1].len(),
            usize::from(2 * QUEUE_ENTRIES + 1) * 8
        );
    }

    #[test]
    fn maps_the_agent_and_optional_recovery_queues() {
        assert_eq!(port_queue(0, false).unwrap(), 0);
        assert_eq!(port_queue(0, true).unwrap(), 1);
        assert_eq!(port_queue(1, false).unwrap(), 4);
        assert_eq!(port_queue(1, true).unwrap(), 5);
        assert_eq!(port_queue(2, false).unwrap(), 6);
        assert_eq!(port_queue(2, true).unwrap(), 7);
        assert!(port_queue(3, false).is_err());
    }
}
